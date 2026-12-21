use branchless::core::dag::{CommitSet, Dag, sorted_commit_set};
use branchless::core::effects::Effects;
use branchless::core::eventlog::{EventLogDb, EventReplayer};
use branchless::core::formatting::Glyphs;
use branchless::core::repo_ext::RepoExt;
use branchless::git::{NonZeroOid, Repo};
use branchless::testing::{GitInitOptions, make_git};

fn open_dag(repo: &Repo) -> eyre::Result<Dag> {
    let effects = Effects::new_suppress_for_test(Glyphs::text());
    let conn = repo.get_db_conn()?;
    let event_log_db = EventLogDb::new(&conn)?;
    let event_replayer = EventReplayer::from_event_log_db(&effects, repo, &event_log_db)?;
    let event_cursor = event_replayer.make_default_cursor();
    let references_snapshot = repo.get_references_snapshot()?;
    Dag::open_and_sync(
        &effects,
        repo,
        &event_replayer,
        event_cursor,
        &references_snapshot,
    )
}

fn assert_topologically_sorted(dag: &Dag, sorted_oids: &[NonZeroOid]) -> eyre::Result<()> {
    for i in 0..sorted_oids.len() {
        for j in (i + 1)..sorted_oids.len() {
            assert!(
                !dag.query_is_ancestor(sorted_oids[j], sorted_oids[i])?,
                "descendant {} appeared before ancestor {}",
                sorted_oids[i],
                sorted_oids[j],
            );
        }
    }
    Ok(())
}

#[test]
fn test_sorted_commit_set_skewed_timestamps() -> eyre::Result<()> {
    let git = make_git()?;
    git.init_repo_with_options(&GitInitOptions {
        run_branchless_init: false,
        ..Default::default()
    })?;
    git.run(&["config", "branchless.core.mainBranch", "master"])?;

    let root = git.commit_file("root", 1)?;

    // Build three branches from `root` with interleaved, inverted commit times:
    // - On branches A and C, timestamps alternate high and low along ancestry
    //   chains, so a descendant can be older than its ancestor.
    // - On branch B, timestamps sit strictly between the high and low times,
    //   creating non-transitive cycles under the old pairwise comparator:
    //   B_k < A_high < A_low < B_k.
    let mut a_oids = Vec::new();
    git.run(&["checkout", "-b", "branch-a", &root.to_string()])?;
    for i in 0..15 {
        let time = if i % 2 == 0 { 1000 + i } else { 10 + i };
        a_oids.push(git.commit_file(&format!("a{i}"), time)?);
    }

    let mut b_oids = Vec::new();
    git.run(&["checkout", "-b", "branch-b", &root.to_string()])?;
    for i in 0..15 {
        b_oids.push(git.commit_file(&format!("b{i}"), 500 + i)?);
    }

    let mut c_oids = Vec::new();
    git.run(&["checkout", "-b", "branch-c", &root.to_string()])?;
    for i in 0..15 {
        let time = if i % 2 == 0 { 2000 + i } else { 5 + i };
        c_oids.push(git.commit_file(&format!("c{i}"), time)?);
    }

    // Interleave commits from the three branches in reverse order; on the old
    // comparator this panics inside `slice::sort_by` with:
    // "user-provided comparison function does not correctly implement a total order".
    let mut oids = Vec::new();
    for i in (0..15).rev() {
        oids.push(a_oids[i]);
        oids.push(b_oids[i]);
        oids.push(c_oids[i]);
    }

    let repo = git.get_repo()?;
    let dag = open_dag(&repo)?;

    let commit_set: CommitSet = oids.iter().copied().collect();
    let sorted = sorted_commit_set(&repo, &dag, &commit_set)?;
    let sorted_oids: Vec<_> = sorted.iter().map(|c| c.get_oid()).collect();
    assert_eq!(sorted_oids.len(), oids.len());
    assert_topologically_sorted(&dag, &sorted_oids)?;

    // Sorting the same set twice must produce the same deterministic order.
    let sorted_again = sorted_commit_set(&repo, &dag, &commit_set)?;
    let sorted_again_oids: Vec<_> = sorted_again.iter().map(|c| c.get_oid()).collect();
    assert_eq!(sorted_oids, sorted_again_oids);

    Ok(())
}

#[test]
fn test_sorted_commit_set_omits_gc_and_handles_unsynced_commits() -> eyre::Result<()> {
    let git = make_git()?;
    git.init_repo_with_options(&GitInitOptions {
        run_branchless_init: false,
        ..Default::default()
    })?;
    git.run(&["config", "branchless.core.mainBranch", "master"])?;

    let root = git.commit_file("root", 1)?;
    git.run(&["checkout", "-b", "gc-branch", &root.to_string()])?;
    let gc_oid = git.commit_file("gc", 2)?;

    // Sync the DAG while `gc_oid` still exists in Git.
    let repo = git.get_repo()?;
    let _dag = open_dag(&repo)?;

    // Delete `gc-branch` and prune `gc_oid` from Git so it stays in the DAG
    // cache but is missing from the object database.
    git.run(&["checkout", "master"])?;
    git.run(&["branch", "-D", "gc-branch"])?;
    git.run(&["reflog", "expire", "--expire=now", "--all"])?;
    git.run(&["gc", "--prune=now"])?;
    let repo = git.get_repo()?;
    assert!(repo.find_commit(gc_oid)?.is_none());

    // Create a detached commit without syncing it into the DAG.
    let effects = Effects::new_suppress_for_test(Glyphs::text());
    let conn = repo.get_db_conn()?;
    let event_log_db = EventLogDb::new(&conn)?;
    let event_replayer = EventReplayer::from_event_log_db(&effects, &repo, &event_log_db)?;
    let event_cursor = event_replayer.make_default_cursor();
    let references_snapshot = repo.get_references_snapshot()?;
    let dag = Dag::open_without_syncing(
        &effects,
        &repo,
        &event_replayer,
        event_cursor,
        &references_snapshot,
    )?;

    git.detach_head()?;
    let unsynced_oid = git.commit_file("unsynced", 3)?;
    let fake_missing_oid: NonZeroOid = "1111111111111111111111111111111111111111".parse()?;

    // 1. Known commits + GC'd commit (fast path through `Dag::sort`).
    let gc_set: CommitSet = [gc_oid, root].into_iter().collect();
    let sorted = sorted_commit_set(&repo, &dag, &gc_set)?;
    assert_eq!(
        sorted.iter().map(|c| c.get_oid()).collect::<Vec<_>>(),
        vec![root]
    );

    // 2. Known + GC'd + unsynced + never-seen missing commits (fallback path).
    let mixed_set: CommitSet = [unsynced_oid, fake_missing_oid, gc_oid, root]
        .into_iter()
        .collect();
    let sorted = sorted_commit_set(&repo, &dag, &mixed_set)?;
    assert_eq!(
        sorted.iter().map(|c| c.get_oid()).collect::<Vec<_>>(),
        vec![root, unsynced_oid]
    );

    Ok(())
}

#[test]
fn test_sorted_commit_set_disconnected_roots() -> eyre::Result<()> {
    let git = make_git()?;
    git.init_repo_with_options(&GitInitOptions {
        run_branchless_init: false,
        ..Default::default()
    })?;
    git.run(&["config", "branchless.core.mainBranch", "master"])?;

    let root1 = git.commit_file("root1", 100)?;
    let child1 = git.commit_file("child1", 1)?;

    git.run(&["checkout", "--orphan", "orphan-branch"])?;
    git.run(&["rm", "-rf", "."])?;
    let root2 = git.commit_file("root2", 50)?;
    let child2 = git.commit_file("child2", 2)?;

    let repo = git.get_repo()?;
    let dag = open_dag(&repo)?;

    let commit_set: CommitSet = [child2, child1, root2, root1].into_iter().collect();
    let sorted = sorted_commit_set(&repo, &dag, &commit_set)?;
    let sorted_oids: Vec<_> = sorted.iter().map(|c| c.get_oid()).collect();
    assert_eq!(sorted_oids.len(), 4);
    assert_topologically_sorted(&dag, &sorted_oids)?;

    Ok(())
}
