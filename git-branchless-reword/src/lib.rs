//! Update commit messages

#![warn(missing_docs)]
#![warn(
    clippy::all,
    clippy::as_conversions,
    clippy::clone_on_ref_ptr,
    clippy::dbg_macro
)]
#![allow(clippy::too_many_arguments, clippy::blocks_in_conditions)]

pub mod dialoguer_edit;

use lib::core::check_out::CheckOutCommitOptions;
use lib::core::repo_ext::RepoExt;
use lib::util::{ExitCode, EyreExitOr};
use rayon::ThreadPoolBuilder;
use std::collections::{HashMap, HashSet};

use std::fmt::Write;
use std::fs::File;
use std::time::SystemTime;

use bstr::{ByteSlice, ByteVec};
use chrono::Local;
use dialoguer_edit::Editor;

use eyre::Context;
use tracing::{instrument, warn};

use lib::core::config::{
    get_comment_char, get_commit_template, get_editor, get_restack_preserve_timestamps,
};
use lib::core::dag::{CommitSet, Dag, sorted_commit_set, union_all};
use lib::core::effects::Effects;
use lib::core::eventlog::{EventLogDb, EventReplayer};
use lib::core::formatting::{Glyphs, Pluralize};
use lib::core::node_descriptors::{CommitOidDescriptor, NodeObject, render_node_descriptors};
use lib::core::rewrite::{
    BuildRebasePlanOptions, ExecuteRebasePlanOptions, ExecuteRebasePlanResult, RebasePlanBuilder,
    RebasePlanPermissions, RepoResource, execute_rebase_plan,
};
use lib::git::{
    Commit, GitRunInfo, MaybeZeroOid, NonZeroOid, Repo, message_prettify, message_wrap,
};

use git_branchless_opts::{ResolveRevsetOptions, Revset};
use git_branchless_revset::resolve_commits;

/// The commit message(s) provided by the user.
#[derive(Debug)]
pub enum InitialCommitMessages {
    /// The user wants to start with an empty (or template) message.
    Discard,

    /// The user wants to fixup a commit.
    FixUp(Revset),

    /// The user provided explicit messages.
    Messages(Vec<String>),
}

/// Open the user's configured commit editor seeded with the provided message.
#[instrument]
pub fn edit_message(git_run_info: &GitRunInfo, repo: &Repo, message: &str) -> eyre::Result<String> {
    let (mut editor, editor_program) = match get_editor(git_run_info, repo)? {
        Some(editor_program) => {
            let mut editor = Editor::new();
            editor.executable(&editor_program);
            (editor, editor_program)
        }
        None => (Editor::new(), "<default>".into()),
    };
    if editor_program == ":" {
        // Special case in Git: treat `:` as a no-op editor.
        return Ok(message.to_string());
    }
    let result = editor
        .require_save(false)
        .edit(message)
        .with_context(|| format!("Invoking editor: '{}'", editor_program.to_string_lossy()))?
        .expect("`Editor::edit` should not return `None` when `require_save` is `false`");
    Ok(result)
}

/// Reword a commit and restack its descendants.
#[instrument]
pub fn reword(
    effects: &Effects,
    revsets: Vec<Revset>,
    resolve_revset_options: &ResolveRevsetOptions,
    messages: InitialCommitMessages,
    wrap: Option<u8>,
    git_run_info: &GitRunInfo,
    force_rewrite_public_commits: bool,
) -> EyreExitOr<()> {
    let repo = Repo::from_current_dir()?;
    let references_snapshot = repo.get_references_snapshot()?;
    let conn = repo.get_db_conn()?;
    let event_log_db = EventLogDb::new(&conn)?;
    let event_replayer = EventReplayer::from_event_log_db(effects, &repo, &event_log_db)?;
    let event_cursor = event_replayer.make_default_cursor();
    let mut dag = Dag::open_and_sync(
        effects,
        &repo,
        &event_replayer,
        event_cursor,
        &references_snapshot,
    )?;

    let commits = match resolve_commits_from_hashes(
        &repo,
        &mut dag,
        effects,
        revsets,
        resolve_revset_options,
    )? {
        Some(commits) => commits,
        None => return Ok(Err(ExitCode(1))),
    };
    let build_options = BuildRebasePlanOptions {
        force_rewrite_public_commits,
        dump_rebase_constraints: false,
        dump_rebase_plan: false,
        detect_duplicate_commits_via_patch_id: false,
    };
    let permissions = match RebasePlanPermissions::verify_rewrite_set(
        &dag,
        build_options,
        &commits.iter().map(|commit| commit.get_oid()).collect(),
    )? {
        Ok(permissions) => permissions,
        Err(err) => {
            err.describe(effects, &repo, &dag)?;
            return Ok(Err(ExitCode(1)));
        }
    };

    let messages = match messages {
        InitialCommitMessages::Discard | InitialCommitMessages::Messages(_) => messages,
        InitialCommitMessages::FixUp(revset) => {
            let commit_to_fixup = match resolve_commit_to_fixup(
                &repo,
                &mut dag,
                effects,
                &revset,
                resolve_revset_options,
                Some(&commits),
            )? {
                Ok(commit) => commit,
                Err(ResolveFixupCommitError::NotAnAncestor) => {
                    writeln!(
                        effects.get_error_stream(),
                        "The commit supplied to --fixup must be an ancestor of all commits being reworded.\nAborting.",
                    )?;
                    return Ok(Err(ExitCode(1)));
                }
                Err(ResolveFixupCommitError::MoreThanOneCommit {
                    revset_to_fixup,
                    commit_count,
                }) => {
                    writeln!(
                        effects.get_error_stream(),
                        "--fixup expects exactly 1 commit, but '{revset_to_fixup}' evaluated to {commit_count}.\nAborting.",
                    )?;
                    return Ok(Err(ExitCode(1)));
                }
            };
            let message = commit_to_fixup.get_summary()?.to_vec();
            let message = format!("fixup! {}", message.into_string_lossy());
            InitialCommitMessages::Messages(vec![message])
        }
    };

    let edit_message_fn = |message: &str| edit_message(git_run_info, &repo, message);

    let messages = match prepare_messages(&repo, messages, &commits, edit_message_fn, wrap)? {
        PrepareMessagesResult::Succeeded { messages } => messages,
        PrepareMessagesResult::IdenticalMessage => {
            writeln!(
                effects.get_output_stream(),
                "Aborting. The message was not edited; nothing to do."
            )?;
            return Ok(Err(ExitCode(1)));
        }
        PrepareMessagesResult::AlreadyUpToDate => {
            writeln!(
                effects.get_output_stream(),
                "No commit messages changed; nothing to do."
            )?;
            return Ok(Ok(()));
        }
        PrepareMessagesResult::EmptyMessage => {
            writeln!(
                effects.get_error_stream(),
                "Aborting reword due to empty commit message."
            )?;
            return Ok(Err(ExitCode(1)));
        }
        PrepareMessagesResult::MismatchedCommits {
            mut duplicates,
            mut missing,
            mut unexpected,
        } => {
            writeln!(
                effects.get_error_stream(),
                "Aborting reword due to mismatched inputs."
            )?;
            if !missing.is_empty() {
                missing.sort_unstable();
                writeln!(
                    effects.get_error_stream(),
                    "{} specified on the command line, but not found in the edited message:\n{}",
                    Pluralize {
                        determiner: Some(("This", "These")),
                        amount: missing.len(),
                        unit: ("commit was", "commits were"),
                    },
                    missing.join(", ")
                )?;
            }
            if !unexpected.is_empty() {
                unexpected.sort_unstable();
                writeln!(
                    effects.get_error_stream(),
                    "{} found in the edited message, but {} not expected:\n{}",
                    Pluralize {
                        determiner: Some(("This", "These")),
                        amount: unexpected.len(),
                        unit: ("commit was", "commits were"),
                    },
                    match unexpected.len() {
                        1 => "was",
                        _ => "were",
                    },
                    unexpected.join(", ")
                )?;
            }
            if !duplicates.is_empty() {
                duplicates.sort_unstable();
                writeln!(
                    effects.get_error_stream(),
                    "{} found in the edited message multiple times:\n{}",
                    Pluralize {
                        determiner: Some(("This", "These")),
                        amount: duplicates.len(),
                        unit: ("commit was", "commits were"),
                    },
                    duplicates.join(", ")
                )?;
            }
            writeln!(
                effects.get_error_stream(),
                "Your edited message has been saved to .git/REWORD_EDITMSG for review and/or manual recovery."
            )?;
            return Ok(Err(ExitCode(1)));
        }
    };

    let rebase_plan = {
        let pool = ThreadPoolBuilder::new().build()?;
        let repo_pool = RepoResource::new_pool(&repo)?;
        let mut builder = RebasePlanBuilder::new(&dag, permissions);

        // Only rewrite the commits whose messages changed, along with their
        // descendants, which have to be rewritten anyway since their parents
        // are changing. The other commits are left alone, so they keep their
        // hashes.
        let changed_oids: CommitSet = messages.keys().copied().collect();
        let visible_descendant_oids =
            dag.filter_visible_commits(dag.query_descendants(changed_oids)?)?;
        let mut oids_to_rewrite: HashSet<NonZeroOid> = dag
            .commit_set_to_vec(&visible_descendant_oids)?
            .into_iter()
            .chain(messages.keys().copied())
            .collect();
        // Requested commits which aren't visible are still rewritten, but only
        // if one of their parents is. Those parents won't be moved otherwise.
        loop {
            let parent_rewritten_oids: Vec<NonZeroOid> = commits
                .iter()
                .filter(|commit| {
                    !oids_to_rewrite.contains(&commit.get_oid())
                        && commit
                            .get_parent_oids()
                            .iter()
                            .any(|parent_oid| oids_to_rewrite.contains(parent_oid))
                })
                .map(|commit| commit.get_oid())
                .collect();
            if parent_rewritten_oids.is_empty() {
                break;
            }
            oids_to_rewrite.extend(parent_rewritten_oids);
        }
        let oids_to_rewrite: CommitSet = oids_to_rewrite.into_iter().collect();

        for oid in dag.commit_set_to_vec(&oids_to_rewrite)? {
            let commit = repo.find_commit_or_fail(oid)?;
            let replacement_oid = match messages.get(&oid) {
                // This looks funny, but just means "leave everything but the message as is"
                Some(message) => {
                    commit.amend_commit(None, None, None, Some(message.as_str()), None)?
                }
                // The message didn't change, but an ancestor's did. Replace
                // the commit with itself so that it's moved as-is, rather than
                // re-applied as a patch, which would drop it if it's empty and
                // can't be done in memory if it's a merge commit.
                None => oid,
            };
            builder.move_subtree(oid, commit.get_parent_oids())?;
            builder.replace_commit(oid, replacement_oid)?;
        }

        match builder.build(effects, &pool, &repo_pool)? {
            Ok(Some(rebase_plan)) => rebase_plan,
            Ok(None) => {
                eyre::bail!(
                    "BUG: rebase plan indicates nothing to do, but rewording should always do something."
                );
            }
            Err(err) => {
                err.describe(effects, &repo, &dag)?;
                return Ok(Err(ExitCode(1)));
            }
        }
    };

    let now = SystemTime::now();
    let event_tx_id = event_log_db.make_transaction_id(now, "reword")?;
    let execute_options = ExecuteRebasePlanOptions {
        now,
        event_tx_id,
        preserve_timestamps: get_restack_preserve_timestamps(&repo)?,
        force_in_memory: true,
        force_on_disk: false,
        dry_run: false,
        resolve_merge_conflicts: false,
        check_out_commit_options: CheckOutCommitOptions {
            additional_args: Default::default(),
            force_detach: false,
            reset: false,
            render_smartlog: false,
        },
    };
    let result = execute_rebase_plan(
        effects,
        git_run_info,
        &repo,
        &event_log_db,
        &rebase_plan,
        &execute_options,
    )?;

    match result {
        ExecuteRebasePlanResult::Succeeded {
            rewritten_oids: Some(rewritten_oids),
        } => {
            let reworded_commits: Vec<Commit> = commits
                .into_iter()
                .filter(|commit| messages.contains_key(&commit.get_oid()))
                .collect();
            render_status_report(&repo, effects, &reworded_commits, &rewritten_oids)?;
            Ok(Ok(()))
        }
        ExecuteRebasePlanResult::Succeeded {
            rewritten_oids: None,
        }
        | ExecuteRebasePlanResult::WouldSucceed => Ok(Ok(())),
        ExecuteRebasePlanResult::DeclinedToMerge {
            failed_merge_info: _,
        } => {
            writeln!(
                effects.get_error_stream(),
                "BUG: Merge failed, but rewording shouldn't cause any merge failures."
            )?;
            Ok(Err(ExitCode(1)))
        }
        ExecuteRebasePlanResult::Failed { exit_code } => Ok(Err(exit_code)),
    }
}

#[must_use]
/// Possible errors when resolving commit for the --fixup flag
pub enum ResolveFixupCommitError {
    /// Error when there are more than one commit supplied to --fixup
    MoreThanOneCommit {
        /// String representation for the revset supplied to --fixup.
        revset_to_fixup: String,
        /// The number of commits that the revset resolves to.
        /// It should be exactly one but it is not, hence the error.
        commit_count: usize,
    },

    /// Error when the commit supplied to --fixup is not an ancestor of
    /// the commit(s) being edited (either reworded or recorded).
    NotAnAncestor,
}

/// Generate a commit message with the fixup! prefix.
pub fn resolve_commit_to_fixup<'repo>(
    repo: &'repo Repo,
    dag: &mut Dag,
    effects: &Effects,
    revset_to_fixup: &Revset, // revset as the fixup! target
    resolve_revset_options: &ResolveRevsetOptions,
    reworded_commits: Option<&[Commit<'_>]>, // whose messages are being reworded
) -> eyre::Result<Result<Commit<'repo>, ResolveFixupCommitError>> {
    let commits_to_fixup = resolve_commits_from_hashes(
        repo,
        dag,
        effects,
        vec![revset_to_fixup.clone()],
        resolve_revset_options,
    )?
    .unwrap_or_default();
    match commits_to_fixup.as_slice() {
        [commit_to_fixup] => {
            if let Some(commits) = reworded_commits {
                // check if commit_to_fixup is an ancestor of all edited commits
                let commits: CommitSet = commits.iter().map(|c| c.get_oid()).collect();
                if !dag.set_contains(
                    &dag.query_common_ancestors(commits)?,
                    commit_to_fixup.get_oid(),
                )? {
                    return Ok(Err(ResolveFixupCommitError::NotAnAncestor));
                }
            }
            Ok(Ok(commit_to_fixup.clone()))
        }
        commits => Ok(Err(ResolveFixupCommitError::MoreThanOneCommit {
            revset_to_fixup: revset_to_fixup.to_string(),
            commit_count: commits.len(),
        })),
    }
}

/// Turn a list of ref-ish strings into a list of Commits.
fn resolve_commits_from_hashes<'repo>(
    repo: &'repo Repo,
    dag: &mut Dag,
    effects: &Effects,
    revsets: Vec<Revset>,
    resolve_revset_options: &ResolveRevsetOptions,
) -> eyre::Result<Option<Vec<Commit<'repo>>>> {
    let commit_sets = match resolve_commits(effects, repo, dag, &revsets, resolve_revset_options) {
        Ok(commit_sets) => commit_sets,
        Err(err) => {
            err.describe(effects)?;
            return Ok(None);
        }
    };

    let commit_set = union_all(&commit_sets);
    let commits = sorted_commit_set(repo, dag, &commit_set)?;

    Ok(Some(commits))
}

/// The result of building the reword message.
#[must_use]
#[derive(Debug)]
enum PrepareMessagesResult {
    /// The reworded message was empty.
    EmptyMessage,

    /// The reworded message matches the original message.
    IdenticalMessage,

    /// The messages provided on the command line already match the commits'
    /// current messages.
    AlreadyUpToDate,

    MismatchedCommits {
        duplicates: Vec<String>,
        missing: Vec<String>,
        unexpected: Vec<String>,
    },

    /// The reworded message was built successfully.
    Succeeded {
        /// The reworded messages for each commit whose message changed.
        /// Commits whose messages are unchanged are left out.
        messages: HashMap<NonZeroOid, String>,
    },
}

/// Prepares the message(s) that will be used for rewording. These are mapped from each commit's
/// NonZeroOid to the relevant message.
#[instrument(skip(edit_message_fn))]
fn prepare_messages(
    repo: &Repo,
    messages: InitialCommitMessages,
    commits: &[Commit],
    edit_message_fn: impl Fn(&str) -> eyre::Result<String>,
    wrap: Option<u8>,
) -> eyre::Result<PrepareMessagesResult> {
    let comment_char = get_comment_char(repo)?;

    let (message, load_editor, discard_messages) = match messages {
        InitialCommitMessages::Discard => {
            (get_commit_template(repo)?.unwrap_or_default(), true, true)
        }
        InitialCommitMessages::FixUp(_) => {
            eyre::bail!("BUG: Fixup should have already been handled!")
        }
        InitialCommitMessages::Messages(ref messages) => {
            let message = messages.clone().join("\n\n");
            let message = message.trim();
            (message.to_string(), message.is_empty(), false)
        }
    };

    if !load_editor {
        let message = message_prettify(message.as_str(), None)?;
        let message = message_wrap(repo, &message, wrap);

        if message.trim().is_empty() {
            return Ok(PrepareMessagesResult::EmptyMessage);
        }

        let messages = commits
            .iter()
            .map(|commit| (commit.get_oid(), message.clone()))
            .collect();

        let messages = only_changed_messages(commits, messages);
        if messages.is_empty() {
            return Ok(PrepareMessagesResult::AlreadyUpToDate);
        }
        return Ok(PrepareMessagesResult::Succeeded { messages });
    };

    let possible_template_message = message.trim();
    let possible_template_message = if possible_template_message.is_empty() {
        String::from("\n")
    } else {
        format!("{possible_template_message}\n\n")
    };
    let possible_template_message = possible_template_message.as_str();
    let discarded_message_header = format!("{comment_char} Original message:\n{comment_char} ");
    let discarded_message_header = discarded_message_header.as_str();
    let discarded_message_padding = format!("\n{comment_char} ");
    let discarded_message_padding = discarded_message_padding.as_str();

    let mut message = String::new();
    // What each commit's section of the editor buffer originally contained,
    // and the short hashes which identify the sections.
    let mut original_sections = HashMap::new();
    let mut short_oids = HashMap::new();
    for commit in commits.iter() {
        let oid = commit.get_short_oid()?;

        let original_message = commit
            .get_message_raw()
            .to_str()
            .with_context(|| {
                eyre::eyre!(
                    "Could not decode commit message for commit: {:?}",
                    commit.get_oid()
                )
            })?
            .trim()
            .to_string();

        let msg = if discard_messages {
            [
                possible_template_message,
                discarded_message_header,
                original_message
                    .split('\n')
                    .collect::<Vec<&str>>()
                    .join(discarded_message_padding)
                    .as_str(),
            ]
            .concat()
        } else {
            original_message
        };

        let section = format!("{msg}\n\n");
        if commits.len() == 1 {
            message.push_str(&section);
        } else {
            message.push_str(&format!("++ reword {oid}\n{section}"));
        }
        original_sections.insert(commit.get_oid(), section);
        short_oids.insert(oid, commit.get_oid());
    }

    let footer = format!(
        "\
            {} Rewording: Please enter the commit {} to apply to {}.\n\
            {} Lines starting with '{}' will be ignored, and an empty message aborts\n\
            {} rewording.",
        comment_char,
        match commits.len() {
            1 => "message",
            _ => "messages",
        },
        Pluralize {
            determiner: Some(("this", "these")),
            amount: commits.len(),
            unit: ("commit", "commits"),
        },
        comment_char,
        comment_char,
        comment_char,
    );
    message.push_str(&footer);

    let original_message = message;
    let edited_message = edit_message_fn(&original_message)?;
    if edited_message == original_message {
        return Ok(PrepareMessagesResult::IdenticalMessage);
    }

    let message = message_prettify(edited_message.as_str(), Some(comment_char))?;
    if message.trim().is_empty() {
        return Ok(PrepareMessagesResult::EmptyMessage);
    }

    let parsed_messages = parse_bulk_edit_message(message, commits, comment_char)?;

    let input_oids: HashSet<NonZeroOid> = commits.iter().map(|c| c.get_oid()).collect();
    let parsed_oids: HashSet<NonZeroOid> = parsed_messages.messages.keys().copied().collect();

    if input_oids != parsed_oids
        || !parsed_messages.duplicates.is_empty()
        || !parsed_messages.unexpected.is_empty()
    {
        let commits: HashMap<NonZeroOid, &Commit> = commits
            .iter()
            .map(|commit| (commit.get_oid(), commit))
            .collect();

        let mut missing = Vec::new();
        for oid in input_oids.difference(&parsed_oids) {
            let short_oid = match commits.get(oid) {
                Some(commit) => commit.get_short_oid()?,
                None => eyre::bail!(
                    "BUG: failed to retrieve known-good parsed OID from list of known-good input OIDs."
                ),
            };
            missing.push(short_oid);
        }

        let mut w = File::create(repo.get_path().join("REWORD_EDITMSG"))
            .context("Creating REWORD_EDITMSG file")?;
        use std::io::Write;
        writeln!(
            &mut w,
            "{} This file was created by `git branchless reword` at {}\n\
        {} You can use it to recover any edits you had made to the included commit {}.\n\
        {} If you don't need (or don't recognize) these edits, it is safe to delete this file.\n\
        \n\
        {}
        ",
            comment_char,
            Local::now().to_rfc2822(),
            comment_char,
            if commits.len() == 1 {
                "message"
            } else {
                "messages"
            },
            comment_char,
            edited_message
        )?;

        return Ok(PrepareMessagesResult::MismatchedCommits {
            duplicates: parsed_messages.duplicates,
            missing,
            unexpected: parsed_messages.unexpected,
        });
    }

    let mut messages = parsed_messages.messages;
    if !discard_messages {
        // Leave out the commits whose sections the user didn't touch, rather
        // than using their re-parsed messages: the cleanup would strip any
        // lines which happen to start with the comment character.
        for oid in find_untouched_commits(&original_sections, &edited_message, &footer, &short_oids)
        {
            messages.remove(&oid);
        }
    }

    let messages = only_changed_messages(commits, messages);
    if messages.is_empty() {
        return Ok(PrepareMessagesResult::IdenticalMessage);
    }
    Ok(PrepareMessagesResult::Succeeded { messages })
}

/// Leave out the messages which are identical to their commit's current
/// message, so that only the commits which are actually changing get
/// rewritten.
fn only_changed_messages(
    commits: &[Commit],
    mut messages: HashMap<NonZeroOid, String>,
) -> HashMap<NonZeroOid, String> {
    for commit in commits {
        let oid = commit.get_oid();
        if messages
            .get(&oid)
            .is_some_and(|message| message.as_bytes() == commit.get_message_raw().as_slice())
        {
            messages.remove(&oid);
        }
    }
    messages
}

/// Find the commits whose sections of the bulk edit message were left as they
/// were, by comparing the raw text (before any cleanup) of each section.
fn find_untouched_commits(
    original_sections: &HashMap<NonZeroOid, String>,
    edited_message: &str,
    footer: &str,
    short_oids: &HashMap<String, NonZeroOid>,
) -> HashSet<NonZeroOid> {
    let edited_message = normalize_section(edited_message);
    // The help text at the end isn't part of the last section, and the user
    // may have deleted it. Only remove it if it's still on its own lines.
    let footer = normalize_section(footer);
    let edited_message = match edited_message.strip_suffix(footer.as_str()) {
        Some(body) if body.is_empty() || body.ends_with('\n') => body,
        _ => edited_message.as_str(),
    };

    let edited_sections = match original_sections.keys().collect::<Vec<_>>().as_slice() {
        // A single commit's message isn't split into sections, unless the
        // user added a `++ reword` line themselves.
        [only_oid]
            if !edited_message
                .lines()
                .any(|line| parse_section_header(line).is_some()) =>
        {
            HashMap::from([(**only_oid, Some(edited_message.to_string()))])
        }
        _ => split_bulk_edit_message(edited_message, short_oids),
    };

    original_sections
        .iter()
        .filter(|(oid, original)| match edited_sections.get(oid) {
            Some(Some(edited)) => normalize_section(original) == normalize_section(edited),
            Some(None) | None => false,
        })
        .map(|(oid, _)| *oid)
        .collect()
}

/// Normalize line endings and trailing whitespace, which editors may change
/// on their own, so that untouched sections compare equal.
fn normalize_section(section: &str) -> String {
    section.replace("\r\n", "\n").trim_ascii_end().to_string()
}

/// If the line starts a section of a bulk edit message, return the hash which
/// it names.
fn parse_section_header(line: &str) -> Option<&str> {
    line.strip_prefix("++ reword").map(str::trim)
}

/// Split a bulk edit message into its raw sections, keyed by the commit named
/// on each section's `++ reword` line. A commit which has more than one
/// section maps to `None`.
fn split_bulk_edit_message(
    message: &str,
    short_oids: &HashMap<String, NonZeroOid>,
) -> HashMap<NonZeroOid, Option<String>> {
    let mut raw_sections: Vec<(&str, String)> = Vec::new();
    for line in message.split_inclusive('\n') {
        if let Some(hash) = parse_section_header(line) {
            raw_sections.push((hash, String::new()));
        } else if let Some((_, section)) = raw_sections.last_mut() {
            section.push_str(line);
        }
    }

    let mut sections = HashMap::new();
    for (hash, section) in raw_sections {
        if let Some(oid) = short_oids.get(hash) {
            sections
                .entry(*oid)
                .and_modify(|existing| *existing = None)
                .or_insert(Some(section));
        }
    }
    sections
}

#[must_use]
#[derive(Debug)]
struct ParseMessageResult {
    /// Commit hashes that were found multiple times while parsing the edited messages.
    duplicates: Vec<String>,

    /// The parsed, formatted messages for rewording.
    messages: HashMap<NonZeroOid, String>,

    /// Commit hashes that were found while parsing the edited messages, but which were not
    /// specified on the command line.
    unexpected: Vec<String>,
}

#[instrument]
fn parse_bulk_edit_message(
    message: String,
    commits: &[Commit],
    comment_char: char,
) -> eyre::Result<ParseMessageResult> {
    let mut commits_oids = HashMap::new();
    for commit in commits.iter() {
        commits_oids.insert(commit.get_short_oid()?, commit.get_oid());
    }

    let message = match commits {
        // For single commits, add the marker line, but only if the user hasn't already done so.
        [only_commit] if !message.contains("++ reword") => {
            format!("++ reword {}\n{}", only_commit.get_short_oid()?, message)
        }
        _ => message,
    };

    // split the bulk message into (hash, msg) tuples
    let msgs = message
        .split("++ reword")
        .filter_map(|msg| msg.split_once('\n'))
        .map(|(hash, msg)| (hash.trim(), msg));

    let mut duplicates = Vec::new();
    let mut messages = HashMap::new();
    let mut unexpected = Vec::new();
    for (hash, msg) in msgs {
        let oid = match commits_oids.get(hash) {
            Some(commit) => *commit,
            None => {
                unexpected.push(hash.to_string());
                continue;
            }
        };
        if messages.contains_key(&oid) {
            duplicates.push(hash.to_string());
            continue;
        }
        messages.insert(oid, message_prettify(msg, Some(comment_char))?);
    }

    Ok(ParseMessageResult {
        duplicates,
        messages,
        unexpected,
    })
}

/// Print a basic status report of what commits were reworded.
#[instrument]
fn render_status_report(
    repo: &Repo,
    effects: &Effects,
    commits: &[Commit],
    rewritten_oids: &HashMap<NonZeroOid, MaybeZeroOid>,
) -> eyre::Result<()> {
    let glyphs = Glyphs::detect();
    let num_commits = commits.len();
    for original_commit in commits {
        let replacement_oid = match rewritten_oids.get(&original_commit.get_oid()) {
            Some(MaybeZeroOid::NonZero(new_oid)) => new_oid,
            Some(MaybeZeroOid::Zero) => {
                warn!(
                    "Encountered ZeroOid after success rewriting commit {}",
                    original_commit.get_oid()
                );
                continue;
            }
            None => {
                writeln!(
                    effects.get_error_stream(),
                    "Warning: Could not find rewritten commit for {}",
                    original_commit.get_oid(),
                )?;
                continue;
            }
        };
        let replacement_commit = repo.find_commit(*replacement_oid)?.unwrap();
        writeln!(
            effects.get_output_stream(),
            "Reworded commit {} as {}",
            glyphs.render(
                // Commit doesn't offer `friendly_describe_oid`, so we'll do it ourselves
                render_node_descriptors(
                    &glyphs,
                    &NodeObject::Commit {
                        commit: original_commit.clone(),
                    },
                    &mut [&mut CommitOidDescriptor::new(true)?],
                )?
            )?,
            glyphs.render(replacement_commit.friendly_describe(&glyphs)?)?
        )?;
    }

    if num_commits != 1 {
        writeln!(
            effects.get_output_stream(),
            "Reworded {num_commits} commits. If this was unintentional, run: git undo",
        )?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lib::testing::make_git;
    use std::collections::BTreeMap;

    #[test]
    fn test_reword_uses_commit_template() -> eyre::Result<()> {
        let git = make_git()?;
        git.init_repo()?;
        let repo = git.get_repo()?;

        let head_oid = git.commit_file("test1", 1)?;
        let head_commit = repo.find_commit_or_fail(head_oid)?;

        {
            let result = prepare_messages(
                &repo,
                InitialCommitMessages::Discard,
                std::slice::from_ref(&head_commit),
                |message| {
                    insta::assert_snapshot!(message.trim(), @"
                    # Original message:
                    # create test1.txt

                    # Rewording: Please enter the commit message to apply to this 1 commit.
                    # Lines starting with '#' will be ignored, and an empty message aborts
                    # rewording.
                    ");
                    Ok(message.to_string())
                },
                None,
            )?;
            insta::assert_debug_snapshot!(result, @"IdenticalMessage");
        }

        git.run(&["config", "commit.template", "template.txt"])?;
        git.write_file_txt(
            "template",
            "\
This is a template!
",
        )?;

        {
            let result = prepare_messages(
                &repo,
                InitialCommitMessages::Discard,
                &[head_commit],
                |message| {
                    insta::assert_snapshot!(message.trim(), @"
                    This is a template!

                    # Original message:
                    # create test1.txt

                    # Rewording: Please enter the commit message to apply to this 1 commit.
                    # Lines starting with '#' will be ignored, and an empty message aborts
                    # rewording.
                    ");
                    Ok(message.to_string())
                },
                None,
            )?;
            insta::assert_debug_snapshot!(result, @"IdenticalMessage");
        }

        Ok(())
    }

    #[test]
    fn test_reword_builds_multi_commit_messages() -> eyre::Result<()> {
        let git = make_git()?;
        git.init_repo()?;
        let repo = git.get_repo()?;

        let test1_oid = git.commit_file("test1", 1)?;
        let test2_oid = git.commit_file("test2", 2)?;
        let test1_commit = repo.find_commit_or_fail(test1_oid)?;
        let test2_commit = repo.find_commit_or_fail(test2_oid)?;

        {
            let result = prepare_messages(
                &repo,
                InitialCommitMessages::Messages([].to_vec()),
                &[test1_commit.clone(), test2_commit.clone()],
                |message| {
                    insta::assert_snapshot!(message.trim(), @"
                    ++ reword 62fc20d
                    create test1.txt

                    ++ reword 96d1c37
                    create test2.txt

                    # Rewording: Please enter the commit messages to apply to these 2 commits.
                    # Lines starting with '#' will be ignored, and an empty message aborts
                    # rewording.
                    ");
                    Ok(message.to_string())
                },
                None,
            )?;
            insta::assert_debug_snapshot!(result, @"IdenticalMessage");
        }

        Ok(())
    }

    #[test]
    fn test_reword_only_returns_changed_messages() -> eyre::Result<()> {
        let git = make_git()?;
        git.init_repo()?;
        let repo = git.get_repo()?;

        let test1_oid = git.commit_file("test1", 1)?;
        let test2_oid = git.commit_file("test2", 2)?;
        let test3_oid = git.commit_file("test3", 3)?;
        let commits = [
            repo.find_commit_or_fail(test1_oid)?,
            repo.find_commit_or_fail(test2_oid)?,
            repo.find_commit_or_fail(test3_oid)?,
        ];

        {
            let result = prepare_messages(
                &repo,
                InitialCommitMessages::Messages([].to_vec()),
                &commits,
                |message| Ok(message.replace("create test2.txt", "new message")),
                None,
            )?;
            insta::assert_debug_snapshot!(result, @r#"
            Succeeded {
                messages: {
                    NonZeroOid(96d1c37a3d4363611c49f7e52186e189a04c531f): "new message\n",
                },
            }
            "#);
        }

        {
            // A section which is edited, but whose message ends up the same as
            // the original after cleanup, is not considered changed.
            let result = prepare_messages(
                &repo,
                InitialCommitMessages::Messages([].to_vec()),
                &commits,
                |message| {
                    Ok(message.replace("create test2.txt\n", "create test2.txt\n# a comment\n"))
                },
                None,
            )?;
            insta::assert_debug_snapshot!(result, @"IdenticalMessage");
        }

        {
            // The help text is joined onto the end of the last message, so it
            // becomes part of that message rather than being ignored.
            let result = prepare_messages(
                &repo,
                InitialCommitMessages::Messages([].to_vec()),
                &commits,
                |message| {
                    Ok(message.replace(
                        "create test3.txt\n\n# Rewording:",
                        "create test3.txt # Rewording:",
                    ))
                },
                None,
            )?;
            insta::assert_debug_snapshot!(result, @r#"
            Succeeded {
                messages: {
                    NonZeroOid(70deb1e28791d8e7dd5a1f0c871a51b91282562f): "create test3.txt # Rewording: Please enter the commit messages to apply to these 3 commits.\n",
                },
            }
            "#);
        }

        {
            // Messages provided on the command line which match a commit's
            // current message don't change that commit.
            let result = prepare_messages(
                &repo,
                InitialCommitMessages::Messages(["create test3.txt".to_string()].to_vec()),
                &commits,
                |_message| eyre::bail!("the editor should not be opened"),
                None,
            )?;
            let messages: BTreeMap<_, _> = match result {
                PrepareMessagesResult::Succeeded { messages } => messages.into_iter().collect(),
                result => eyre::bail!("Unexpected result: {result:?}"),
            };
            insta::assert_debug_snapshot!(messages, @r#"
            {
                NonZeroOid(62fc20d2a290daea0d52bdc2ed2ad4be6491010e): "create test3.txt\n",
                NonZeroOid(96d1c37a3d4363611c49f7e52186e189a04c531f): "create test3.txt\n",
            }
            "#);
        }

        Ok(())
    }

    #[test]
    fn test_reword_keeps_comment_lines_in_untouched_messages() -> eyre::Result<()> {
        let git = make_git()?;
        git.init_repo()?;
        let repo = git.get_repo()?;

        let test1_oid = git.commit_file("test1", 1)?;
        git.write_file_txt("test2", "test2 contents\n")?;
        git.run(&["add", "."])?;
        git.run(&["commit", "-m", "fix parser", "-m", "#123 was the cause"])?;
        let test2_oid = repo.get_head_info()?.oid.unwrap();
        let commits = [
            repo.find_commit_or_fail(test1_oid)?,
            repo.find_commit_or_fail(test2_oid)?,
        ];

        let result = prepare_messages(
            &repo,
            InitialCommitMessages::Messages([].to_vec()),
            &commits,
            |message| Ok(message.replace("create test1.txt", "new message")),
            None,
        )?;
        // The `#123` line wasn't removed from the second commit's message,
        // because that commit isn't being reworded at all.
        insta::assert_debug_snapshot!(result, @r#"
        Succeeded {
            messages: {
                NonZeroOid(62fc20d2a290daea0d52bdc2ed2ad4be6491010e): "new message\n",
            },
        }
        "#);

        Ok(())
    }

    #[test]
    fn test_reword_ignores_edits_to_help_text_and_line_endings() -> eyre::Result<()> {
        let git = make_git()?;
        git.init_repo()?;
        let repo = git.get_repo()?;

        let test1_oid = git.commit_file("test1", 1)?;
        git.run(&[
            "commit",
            "--allow-empty",
            "-m",
            "fix parser",
            "-m",
            "#123 was the cause",
        ])?;
        let test2_oid = repo.get_head_info()?.oid.unwrap();
        let test1_commit = repo.find_commit_or_fail(test1_oid)?;
        let test2_commit = repo.find_commit_or_fail(test2_oid)?;
        let commits = [test1_commit.clone(), test2_commit.clone()];
        let remove_help_text =
            |message: &str| message.split("# Rewording:").next().unwrap().to_string();

        {
            // The help text is removed along with the edit, so the last
            // section no longer ends the same way.
            let result = prepare_messages(
                &repo,
                InitialCommitMessages::Messages([].to_vec()),
                &commits,
                |message| {
                    Ok(remove_help_text(
                        &message.replace("create test1.txt", "new message"),
                    ))
                },
                None,
            )?;
            insta::assert_debug_snapshot!(result, @r#"
            Succeeded {
                messages: {
                    NonZeroOid(62fc20d2a290daea0d52bdc2ed2ad4be6491010e): "new message\n",
                },
            }
            "#);
        }

        {
            // The editor saved the file with Windows line endings.
            let result = prepare_messages(
                &repo,
                InitialCommitMessages::Messages([].to_vec()),
                &commits,
                |message| {
                    Ok(message
                        .replace("create test1.txt", "new message")
                        .replace('\n', "\r\n"))
                },
                None,
            )?;
            insta::assert_debug_snapshot!(result, @r#"
            Succeeded {
                messages: {
                    NonZeroOid(62fc20d2a290daea0d52bdc2ed2ad4be6491010e): "new message\n",
                },
            }
            "#);
        }

        {
            // Only the help text is removed for a single commit.
            let result = prepare_messages(
                &repo,
                InitialCommitMessages::Messages([].to_vec()),
                std::slice::from_ref(&test2_commit),
                |message| Ok(remove_help_text(message)),
                None,
            )?;
            insta::assert_debug_snapshot!(result, @"IdenticalMessage");
        }

        {
            let result = prepare_messages(
                &repo,
                InitialCommitMessages::Messages(["create test1.txt".to_string()].to_vec()),
                std::slice::from_ref(&test1_commit),
                |_message| eyre::bail!("the editor should not be opened"),
                None,
            )?;
            insta::assert_debug_snapshot!(result, @"AlreadyUpToDate");
        }

        Ok(())
    }

    #[test]
    fn test_reword_discard_rewords_untouched_sections() -> eyre::Result<()> {
        let git = make_git()?;
        git.init_repo()?;
        let repo = git.get_repo()?;

        let test1_oid = git.commit_file("test1", 1)?;
        let test2_oid = git.commit_file("test2", 2)?;
        let commits = [
            repo.find_commit_or_fail(test1_oid)?,
            repo.find_commit_or_fail(test2_oid)?,
        ];

        git.run(&["config", "commit.template", "template.txt"])?;
        git.write_file_txt("template", "This is a template!\n")?;

        // When discarding messages, a section left as it was means "use the
        // template", not "keep the original message".
        let result = prepare_messages(
            &repo,
            InitialCommitMessages::Discard,
            &commits,
            |message| Ok(message.replacen("This is a template!", "new message", 1)),
            None,
        )?;
        let messages: BTreeMap<_, _> = match result {
            PrepareMessagesResult::Succeeded { messages } => messages.into_iter().collect(),
            result => eyre::bail!("Unexpected result: {result:?}"),
        };
        insta::assert_debug_snapshot!(messages, @r#"
        {
            NonZeroOid(62fc20d2a290daea0d52bdc2ed2ad4be6491010e): "new message\n",
            NonZeroOid(96d1c37a3d4363611c49f7e52186e189a04c531f): "This is a template!\n",
        }
        "#);

        Ok(())
    }

    #[test]
    fn test_reword_parses_bulk_edit_message() -> eyre::Result<()> {
        let git = make_git()?;
        git.init_repo()?;
        let repo = git.get_repo()?;

        let test1_oid = git.commit_file("test1", 1)?;
        let test2_oid = git.commit_file("test2", 2)?;
        let test1_commit = repo.find_commit_or_fail(test1_oid)?;
        let test2_commit = repo.find_commit_or_fail(test2_oid)?;

        {
            let mut result = parse_bulk_edit_message(
                String::from(
                    "++ reword 62fc20d\n\
                create test1.txt\n\
                \n\
                ++ reword 96d1c37\n\
                create test2.txt\n",
                ),
                &[test1_commit.clone(), test2_commit.clone()],
                '#',
            )?;

            // Convert the messages HashMap into the sorted map for testing
            let messages: BTreeMap<_, _> = result.messages.iter().collect();
            insta::assert_debug_snapshot!(messages, @r#"
            {
                NonZeroOid(62fc20d2a290daea0d52bdc2ed2ad4be6491010e): "create test1.txt\n",
                NonZeroOid(96d1c37a3d4363611c49f7e52186e189a04c531f): "create test2.txt\n",
            }
            "#
            );

            // clear the messages map b/c its contents have already been tested
            result.messages.clear();
            insta::assert_debug_snapshot!(result, @"
            ParseMessageResult {
                duplicates: [],
                messages: {},
                unexpected: [],
            }
            "
            );
        };

        Ok(())
    }

    #[test]
    fn test_reword_parses_unexpected_and_duplicate_commit_hashs() -> eyre::Result<()> {
        let git = make_git()?;
        git.init_repo()?;
        let repo = git.get_repo()?;

        let test1_oid = git.commit_file("test1", 1)?;
        let test1_commit = repo.find_commit_or_fail(test1_oid)?;

        {
            let result = parse_bulk_edit_message(
                String::from(
                    "++ reword 62fc20d\n\
                create test1.txt\n\
                \n\
                ++ reword abc123\n\
                this commit doesn't exist\n\
                \n\
                ++ reword 62fc20d\n\
                this commit has been duplicated\n\
                \n",
                ),
                std::slice::from_ref(&test1_commit),
                '#',
            )?;

            insta::assert_debug_snapshot!(result, @r#"
            ParseMessageResult {
                duplicates: [
                    "62fc20d",
                ],
                messages: {
                    NonZeroOid(62fc20d2a290daea0d52bdc2ed2ad4be6491010e): "create test1.txt\n",
                },
                unexpected: [
                    "abc123",
                ],
            }
            "#
            );
        };

        Ok(())
    }
}
