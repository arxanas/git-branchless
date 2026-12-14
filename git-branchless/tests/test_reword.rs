use lib::testing::{GitRunOptions, make_git};

#[test]
fn test_reword_head() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.commit_file("test1", 1)?;
    git.run(&["branch", "test1"])?;
    git.commit_file("test2", 2)?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    :
    O 62fc20d (test1) create test1.txt
    |
    @ 96d1c37 (> master) create test2.txt
    ");

    git.branchless("reword", &["--force-rewrite", "--message", "foo"])?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    :
    O 62fc20d (test1) create test1.txt
    |
    @ c1f5400 (> master) foo
    ");

    Ok(())
}

#[test]
fn test_reword_current_commit_not_head() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.commit_file("test1", 1)?;
    git.run(&["branch", "test1"])?;
    git.commit_file("test2", 2)?;
    git.run(&["checkout", "test1"])?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    :
    @ 62fc20d (> test1) create test1.txt
    |
    O 96d1c37 (master) create test2.txt
    ");

    git.branchless("reword", &["--force-rewrite", "--message", "foo"])?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    :
    @ a6f8868 (> test1) foo
    |
    O 5207ad5 (master) create test2.txt
    ");

    Ok(())
}

#[test]
fn test_reword_with_multiple_messages() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.commit_file("test1", 1)?;

    let (stdout, _stderr) = git.run(&["log", "-n", "1", "--format=%h%n%B"])?;
    insta::assert_snapshot!(stdout, @"
    62fc20d
    create test1.txt
    ");

    git.branchless("reword", &["-f", "-m", "foo", "-m", "bar"])?;

    let (stdout, _stderr) = git.run(&["log", "-n", "1", "--format=%h%n%B"])?;
    insta::assert_snapshot!(stdout, @"
    34ae21e
    foo

    bar
    ");

    Ok(())
}

#[test]
fn test_reword_preserves_comment_lines_for_messages_on_cli() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.commit_file("test1", 1)?;

    let (stdout, _stderr) = git.run(&["log", "-n", "1", "--format=%h%n%B"])?;
    insta::assert_snapshot!(stdout, @"
    62fc20d
    create test1.txt
    ");

    // try adding several messages that start w/ '#'
    git.branchless(
        "reword",
        &["-f", "-m", "foo", "-m", "# bar", "-m", "#", "-m", "buz"],
    )?;

    // confirm the '#' messages aren't present
    let (stdout, _stderr) = git.run(&["log", "-n", "1", "--format=%h%n%B"])?;
    insta::assert_snapshot!(stdout, @"
    11a0c54
    foo

    # bar

    #

    buz
    ");

    Ok(())
}

#[test]
fn test_reword_non_head_commit() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.commit_file("test1", 1)?;
    git.run(&["branch", "test1"])?;
    git.commit_file("test2", 2)?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    :
    O 62fc20d (test1) create test1.txt
    |
    @ 96d1c37 (> master) create test2.txt
    ");

    git.branchless("reword", &["HEAD^", "--force-rewrite", "--message", "bar"])?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    :
    O 8d4a670 (test1) bar
    |
    @ 8f7f70e (> master) create test2.txt
    ");

    Ok(())
}

#[test]
fn test_reword_multiple_commits_on_same_branch() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.commit_file("test1", 1)?;
    git.run(&["branch", "test1"])?;
    git.commit_file("test2", 2)?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    :
    O 62fc20d (test1) create test1.txt
    |
    @ 96d1c37 (> master) create test2.txt
    ");

    let (_stdout, _stderr) = git.branchless(
        "reword",
        &["HEAD", "HEAD^", "--force-rewrite", "--message", "foo"],
    )?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    :
    O a6f8868 (test1) foo
    |
    @ e2308b3 (> master) foo
    ");

    Ok(())
}

#[test]
fn test_reword_tree() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;

    git.commit_file("test1", 1)?;
    git.commit_file("test2", 2)?;
    git.detach_head()?;
    let test3_oid = git.commit_file("test3", 3)?;
    git.commit_file("test4", 4)?;
    git.run(&["checkout", &test3_oid.to_string()])?;
    git.commit_file("test5", 5)?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @r"
    :
    O 96d1c37 (master) create test2.txt
    |
    o 70deb1e create test3.txt
    |\
    | o 355e173 create test4.txt
    |
    @ 9ea1b36 create test5.txt
    ");

    let (_stdout, _stderr) =
        git.branchless("reword", &[&test3_oid.to_string(), "--message", "foo"])?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @r"
    :
    O 96d1c37 (master) create test2.txt
    |
    o 929b68d foo
    |\
    | o a367935 create test4.txt
    |
    @ 38f9ce9 create test5.txt
    ");

    Ok(())
}

#[test]
fn test_reword_across_branches() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;

    let test1_oid = git.commit_file("test1", 1)?;
    git.detach_head()?;
    let test2_oid = git.commit_file("test2", 2)?;
    git.commit_file("test3", 3)?;
    git.run(&["checkout", &test1_oid.to_string()])?;
    let test4_oid = git.commit_file("test4", 4)?;
    git.commit_file("test5", 5)?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @r"
    :
    O 62fc20d (master) create test1.txt
    |\
    | o 96d1c37 create test2.txt
    | |
    | o 70deb1e create test3.txt
    |
    o bf0d52a create test4.txt
    |
    @ 848121c create test5.txt
    ");

    let (_stdout, _stderr) = git.branchless(
        "reword",
        &[
            &test2_oid.to_string(),
            &test4_oid.to_string(),
            "--message",
            "foo",
        ],
    )?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @r"
    :
    O 62fc20d (master) create test1.txt
    |\
    | o c1f5400 foo
    | |
    | o 1c9ad63 create test3.txt
    |
    o 3c442fc foo
    |
    @ 8648fbd create test5.txt
    ");

    Ok(())
}

#[test]
fn test_reword_exit_early_public_commit() -> eyre::Result<()> {
    let git = make_git()?;

    git.init_repo()?;
    git.commit_file("test1", 1)?;

    {
        let (stdout, _stderr) = git.branchless_with_options(
            "reword",
            &[],
            &GitRunOptions {
                expected_exit_code: 1,
                ..Default::default()
            },
        )?;
        insta::assert_snapshot!(stdout, @"
        You are trying to rewrite 1 public commit, such as: 62fc20d create test1.txt
        It is generally not advised to rewrite public commits, because your
        collaborators will have difficulty merging your changes.
        Retry with -f/--force-rewrite to proceed anyways.
        ");
    }

    Ok(())
}

#[test]
fn test_reword_fixup_head() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.run(&["checkout", "-b", "test"])?;
    git.commit_file("test1", 1)?;
    git.commit_file("test2", 2)?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    O f777ecc (master) create initial.txt
    |
    o 62fc20d create test1.txt
    |
    @ 96d1c37 (> test) create test2.txt
    ");

    git.branchless("reword", &["--fixup", "HEAD^"])?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    O f777ecc (master) create initial.txt
    |
    o 62fc20d create test1.txt
    |
    @ 9a86e82 (> test) fixup! create test1.txt
    ");

    Ok(())
}

#[test]
fn test_reword_fixup_non_head_commit() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.run(&["checkout", "-b", "test"])?;
    git.commit_file("test1", 1)?;
    git.commit_file("test2", 2)?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    O f777ecc (master) create initial.txt
    |
    o 62fc20d create test1.txt
    |
    @ 96d1c37 (> test) create test2.txt
    ");

    git.branchless("reword", &["HEAD^", "--fixup", "roots(all())"])?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    O f777ecc (master) create initial.txt
    |
    o aa7ed8f fixup! create initial.txt
    |
    @ 7e17323 (> test) create test2.txt
    ");

    Ok(())
}

#[test]
fn test_reword_fixup_multiple_commits() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.run(&["checkout", "-b", "test"])?;
    git.commit_file("test1", 1)?;
    git.commit_file("test2", 2)?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    O f777ecc (master) create initial.txt
    |
    o 62fc20d create test1.txt
    |
    @ 96d1c37 (> test) create test2.txt
    ");

    git.branchless("reword", &["stack()", "--fixup", "roots(all())"])?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    O f777ecc (master) create initial.txt
    |
    o aa7ed8f fixup! create initial.txt
    |
    @ 5a30497 (> test) fixup! create initial.txt
    ");

    Ok(())
}

#[test]
fn test_reword_fixup_only_accepts_single_commit() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.run(&["checkout", "-b", "test"])?;
    git.commit_file("test1", 1)?;
    git.commit_file("test2", 2)?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    O f777ecc (master) create initial.txt
    |
    o 62fc20d create test1.txt
    |
    @ 96d1c37 (> test) create test2.txt
    ");

    let (_stdout, stderr) = git.branchless_with_options(
        "reword",
        &["--fixup", "ancestors(HEAD)"],
        &GitRunOptions {
            expected_exit_code: 1,
            ..Default::default()
        },
    )?;
    insta::assert_snapshot!(stderr, @"
    --fixup expects exactly 1 commit, but 'ancestors(HEAD)' evaluated to 3.
    Aborting.
    ");

    Ok(())
}

#[test]
fn test_reword_fixup_ancestry_issue() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.run(&["checkout", "-b", "test"])?;
    git.commit_file("test1", 1)?;
    git.commit_file("test2", 2)?;

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    O f777ecc (master) create initial.txt
    |
    o 62fc20d create test1.txt
    |
    @ 96d1c37 (> test) create test2.txt
    ");

    let (_stdout, stderr) = git.branchless_with_options(
        "reword",
        &["HEAD^", "--fixup", "HEAD"],
        &GitRunOptions {
            expected_exit_code: 1,
            ..Default::default()
        },
    )?;
    insta::assert_snapshot!(stderr, @"
    The commit supplied to --fixup must be an ancestor of all commits being reworded.
    Aborting.
    ");

    Ok(())
}

#[test]
fn test_reword_merge_commit() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_reference_transactions()? {
        return Ok(());
    }
    git.init_repo()?;

    git.commit_file("test1", 1)?;
    git.detach_head()?;
    let test2_oid = git.commit_file("test2", 2)?;
    git.run(&["checkout", "HEAD^"])?;
    git.commit_file("test3", 3)?;
    git.run(&["merge", &test2_oid.to_string()])?;

    {
        let stdout = git.smartlog()?;
        insta::assert_snapshot!(stdout, @r"
        :
        O 62fc20d (master) create test1.txt
        |\
        | o 96d1c37 create test2.txt
        | & (merge) a4dd9b0 Merge commit '96d1c37a3d4363611c49f7e52186e189a04c531f' into HEAD
        |
        o 4838e49 create test3.txt
        |
        | & (merge) 96d1c37 create test2.txt
        |/
        @ a4dd9b0 Merge commit '96d1c37a3d4363611c49f7e52186e189a04c531f' into HEAD
        ");
    }

    {
        let (stdout, stderr) = git.branchless("reword", &["-m", "new message"])?;
        insta::assert_snapshot!(stderr, @"
        branchless: creating working copy snapshot
        Previous HEAD position was a4dd9b0 Merge commit '96d1c37a3d4363611c49f7e52186e189a04c531f' into HEAD
        branchless: processing 1 update: ref HEAD
        HEAD is now at 2fc54bd new message
        branchless: processing checkout
        ");
        insta::assert_snapshot!(stdout, @"
        Attempting rebase in-memory...
        [1/1] Committed as: 2fc54bd new message
        branchless: processing 1 rewritten commit
        branchless: running command: <git-executable> checkout 2fc54bd59c79078e6d9012df241bcc90f0199596 --
        In-memory rebase succeeded.
        Reworded commit a4dd9b0 as 2fc54bd new message
        ");
    }

    {
        let stdout = git.smartlog()?;
        insta::assert_snapshot!(stdout, @r"
        :
        O 62fc20d (master) create test1.txt
        |\
        | o 96d1c37 create test2.txt
        | & (merge) 2fc54bd new message
        |
        o 4838e49 create test3.txt
        |
        | & (merge) 96d1c37 create test2.txt
        |/
        @ 2fc54bd new message
        ");
    }

    {
        let (stdout, _stderr) = git.run(&["diff", "master"])?;
        insta::assert_snapshot!(stdout, @"
        diff --git a/test2.txt b/test2.txt
        new file mode 100644
        index 0000000..4e512d2
        --- /dev/null
        +++ b/test2.txt
        @@ -0,0 +1 @@
        +test2 contents
        diff --git a/test3.txt b/test3.txt
        new file mode 100644
        index 0000000..a474f4e
        --- /dev/null
        +++ b/test3.txt
        @@ -0,0 +1 @@
        +test3 contents
        ");
    }

    {
        let (stdout, _stderr) = git.branchless("reword", &["draft()", "-m", "new message 2"])?;
        insta::assert_snapshot!(stdout, @"
        Attempting rebase in-memory...
        [1/3] Committed as: 11f31c5 new message 2
        [2/3] Committed as: 800dd6c new message 2
        [3/3] Committed as: 930244c new message 2
        branchless: processing 3 rewritten commits
        branchless: running command: <git-executable> checkout 930244cad08ebb6278b3b606c45a6848dcc5cc74 --
        In-memory rebase succeeded.
        Reworded commit 96d1c37 as 800dd6c new message 2
        Reworded commit 4838e49 as 11f31c5 new message 2
        Reworded commit 2fc54bd as 930244c new message 2
        Reworded 3 commits. If this was unintentional, run: git undo
        ");
    }

    {
        let stdout = git.smartlog()?;
        insta::assert_snapshot!(stdout, @r"
        :
        O 62fc20d (master) create test1.txt
        |\
        | o 800dd6c new message 2
        | & (merge) 930244c new message 2
        |
        o 11f31c5 new message 2
        |
        | & (merge) 800dd6c new message 2
        |/
        @ 930244c new message 2
        ");
    }

    {
        let (stdout, _stderr) = git.run(&["diff", "master"])?;
        insta::assert_snapshot!(stdout, @"
        diff --git a/test2.txt b/test2.txt
        new file mode 100644
        index 0000000..4e512d2
        --- /dev/null
        +++ b/test2.txt
        @@ -0,0 +1 @@
        +test2 contents
        diff --git a/test3.txt b/test3.txt
        new file mode 100644
        index 0000000..a474f4e
        --- /dev/null
        +++ b/test3.txt
        @@ -0,0 +1 @@
        +test3 contents
        ");
    }

    Ok(())
}

#[test]
fn test_reword_message_wrapping() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.detach_head()?;
    git.commit_file("test1", 1)?;

    {
        // no wrapping
        git.branchless(
            "reword",
            &["-m", "foo bar baz foo bar baz foo bar baz foo bar baz"],
        )?;

        let (stdout, _stderr) = git.run(&["show", "--name-only"])?;
        insta::assert_snapshot!(stdout, @r###"
        commit 41deef29dbfe68c963ebc558cded5550c859b751
        Author: Testy McTestface <test@example.com>
        Date:   Thu Oct 29 12:34:56 2020 -0100

            foo bar baz foo bar baz foo bar baz foo bar baz

        test1.txt
        "###);
    }

    {
        // --wrap flag
        git.branchless(
            "reword",
            &[
                "-m",
                "foo bar baz foo bar baz foo bar baz foo bar baz",
                "--wrap",
                "20",
            ],
        )?;

        let (stdout, _stderr) = git.run(&["show", "--name-only"])?;
        insta::assert_snapshot!(stdout, @r###"
        commit 205d83769a5c2f84feb3e9fd99cc2f73a841abb9
        Author: Testy McTestface <test@example.com>
        Date:   Thu Oct 29 12:34:56 2020 -0100

            foo bar baz foo bar
            baz foo bar baz foo
            bar baz

        test1.txt
        "###);
    }

    {
        // wrapping config
        git.run(&["config", "branchless.record.wrapWidth", "15"])?;

        git.branchless(
            "reword",
            &["-m", "foo bar baz foo bar baz foo bar baz foo bar baz"],
        )?;

        let (stdout, _stderr) = git.run(&["show", "--name-only"])?;
        insta::assert_snapshot!(stdout, @r###"
        commit 10f819082d89fdeb171d12629cebf129a1f6017d
        Author: Testy McTestface <test@example.com>
        Date:   Thu Oct 29 12:34:56 2020 -0100

            foo bar baz foo
            bar baz foo bar
            baz foo bar baz

        test1.txt
        "###);
    }

    Ok(())
}

/// Make `git reword` use an "editor" which replaces the line `from` with `to`.
#[cfg(unix)]
fn replace_line_editor(
    git: &lib::testing::Git,
    from: &str,
    to: &str,
) -> eyre::Result<GitRunOptions> {
    let script_path = git.repo_path.join(".git").join("reword-editor.sh");
    std::fs::write(
        &script_path,
        format!("#!/bin/sh\nsed 's/^{from}$/{to}/' \"$1\" > \"$1.tmp\" && mv \"$1.tmp\" \"$1\"\n"),
    )?;
    Ok(GitRunOptions {
        env: [(
            "GIT_EDITOR".to_string(),
            format!("sh '{}'", script_path.display()),
        )]
        .into_iter()
        .collect(),
        ..Default::default()
    })
}

#[cfg(unix)]
#[test]
fn test_reword_only_rewrites_changed_commits() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.detach_head()?;
    git.commit_file("test1", 1)?;
    git.commit_file("test2", 2)?;
    git.run(&["branch", "middle"])?;
    git.commit_file("test3", 3)?;
    git.commit_file("test4", 4)?;

    {
        let stdout = git.smartlog()?;
        insta::assert_snapshot!(stdout, @"
        O f777ecc (master) create initial.txt
        |
        o 62fc20d create test1.txt
        |
        o 96d1c37 (middle) create test2.txt
        |
        o 70deb1e create test3.txt
        |
        @ 355e173 create test4.txt
        ");
    }

    {
        let options = replace_line_editor(&git, "create test3.txt", "new message")?;
        let (stdout, _stderr) = git.branchless_with_options("reword", &[], &options)?;
        insta::assert_snapshot!(stdout, @"
        Attempting rebase in-memory...
        [1/2] Committed as: a8ca7b2 new message
        [2/2] Committed as: 25fa4bf create test4.txt
        branchless: processing 2 rewritten commits
        branchless: running command: <git-executable> checkout 25fa4bf388ca061d40b65d37d0096b6e667b6158 --
        In-memory rebase succeeded.
        Reworded commit 70deb1e as a8ca7b2 new message
        ");
    }

    {
        // The commits below the reworded one, and the branch pointing to one
        // of them, were left alone.
        let stdout = git.smartlog()?;
        insta::assert_snapshot!(stdout, @"
        O f777ecc (master) create initial.txt
        |
        o 62fc20d create test1.txt
        |
        o 96d1c37 (middle) create test2.txt
        |
        o a8ca7b2 new message
        |
        @ 25fa4bf create test4.txt
        ");
    }

    Ok(())
}

#[cfg(unix)]
#[test]
fn test_reword_keeps_unchanged_descendants_as_is() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.detach_head()?;
    git.commit_file("test1", 1)?;
    git.run(&[
        "commit",
        "--allow-empty",
        "-m",
        "fix parser",
        "-m",
        "#123 was the cause",
    ])?;
    git.commit_file("test2", 2)?;

    {
        let stdout = git.smartlog()?;
        insta::assert_snapshot!(stdout, @"
        O f777ecc (master) create initial.txt
        |
        o 62fc20d create test1.txt
        |
        o 42b1893 fix parser
        |
        @ 589cc2d create test2.txt
        ");
    }

    {
        let options = replace_line_editor(&git, "create test1.txt", "new message")?;
        let (stdout, _stderr) = git.branchless_with_options("reword", &[], &options)?;
        insta::assert_snapshot!(stdout, @"
        Attempting rebase in-memory...
        [1/3] Committed as: a912344 new message
        [2/3] Committed as: a694097 fix parser
        [3/3] Committed as: 7103c60 create test2.txt
        branchless: processing 3 rewritten commits
        branchless: running command: <git-executable> checkout 7103c60430170d9a426c908d223ca8cc232f782c --
        In-memory rebase succeeded.
        Reworded commit 62fc20d as a912344 new message
        ");
    }

    {
        // The empty commit wasn't dropped, and the line of its message which
        // starts with the comment character wasn't removed.
        let stdout = git.smartlog()?;
        insta::assert_snapshot!(stdout, @"
        O f777ecc (master) create initial.txt
        |
        o a912344 new message
        |
        o a694097 fix parser
        |
        @ 7103c60 create test2.txt
        ");
        let (stdout, _stderr) = git.run(&["log", "-n", "1", "--format=%B", "HEAD^"])?;
        insta::assert_snapshot!(stdout, @"
        fix parser

        #123 was the cause
        ");
    }

    Ok(())
}

#[cfg(unix)]
#[test]
fn test_reword_keeps_unchanged_commits_without_preserving_timestamps() -> eyre::Result<()> {
    let git = make_git()?;

    git.init_repo()?;
    git.run(&["config", "branchless.restack.preserveTimestamps", "false"])?;
    git.detach_head()?;
    git.commit_file("test1", 1)?;
    git.commit_file("test2", 2)?;
    git.run(&["branch", "middle"])?;
    git.commit_file("test3", 3)?;

    let (middle_before, _stderr) = git.run(&["rev-parse", "middle"])?;
    let options = replace_line_editor(&git, "create test3.txt", "new message")?;
    git.branchless_with_options("reword", &[], &options)?;

    // Commit hashes for the rewritten commits depend on the current time, so
    // only compare the ones that are expected to stay the same.
    let (middle_after, _stderr) = git.run(&["rev-parse", "middle"])?;
    let (parent_after, _stderr) = git.run(&["rev-parse", "HEAD^"])?;
    assert_eq!(middle_before, middle_after);
    assert_eq!(middle_before, parent_after);
    let (stdout, _stderr) = git.run(&["log", "-n", "1", "--format=%s"])?;
    insta::assert_snapshot!(stdout, @"new message");

    Ok(())
}

#[test]
fn test_reword_same_message_on_cli_does_nothing() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.detach_head()?;
    git.commit_file("test1", 1)?;

    let (stdout, _stderr) = git.branchless("reword", &["-m", "create test1.txt"])?;
    insta::assert_snapshot!(stdout, @"No commit messages changed; nothing to do.");

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    O f777ecc (master) create initial.txt
    |
    @ 62fc20d create test1.txt
    ");

    Ok(())
}

#[test]
fn test_reword_keeps_empty_descendant_commits() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.detach_head()?;
    git.commit_file("test1", 1)?;
    git.run(&["commit", "--allow-empty", "-m", "empty commit"])?;

    let (stdout, _stderr) = git.branchless("reword", &["HEAD^", "-m", "new message"])?;
    insta::assert_snapshot!(stdout, @"
    Attempting rebase in-memory...
    [1/2] Committed as: a912344 new message
    [2/2] Committed as: c04a3f3 empty commit
    branchless: processing 2 rewritten commits
    branchless: running command: <git-executable> checkout c04a3f34076175980e5c31153300a42f090ad990 --
    In-memory rebase succeeded.
    Reworded commit 62fc20d as a912344 new message
    ");

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @"
    O f777ecc (master) create initial.txt
    |
    o a912344 new message
    |
    @ c04a3f3 empty commit
    ");

    Ok(())
}

#[test]
fn test_reword_parent_of_merge_commit() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_reference_transactions()? {
        return Ok(());
    }
    git.init_repo()?;
    git.commit_file("test1", 1)?;
    git.detach_head()?;
    let test2_oid = git.commit_file("test2", 2)?;
    git.run(&["checkout", "HEAD^"])?;
    git.commit_file("test3", 3)?;
    git.run(&["merge", &test2_oid.to_string()])?;

    let (stdout, _stderr) =
        git.branchless("reword", &[&test2_oid.to_string(), "-m", "new message"])?;
    insta::assert_snapshot!(stdout, @"
    Attempting rebase in-memory...
    [1/2] Committed as: 5a001c6 new message
    [2/2] Committed as: f481b11 Merge commit '96d1c37a3d4363611c49f7e52186e189a04c531f' into HEAD
    branchless: processing 2 rewritten commits
    branchless: running command: <git-executable> checkout f481b115020fec69764204f891d4902c64e7e7e8 --
    In-memory rebase succeeded.
    Reworded commit 96d1c37 as 5a001c6 new message
    ");

    let stdout = git.smartlog()?;
    insta::assert_snapshot!(stdout, @r"
    :
    O 62fc20d (master) create test1.txt
    |\
    | o 5a001c6 new message
    | & (merge) f481b11 Merge commit '96d1c37a3d4363611c49f7e52186e189a04c531f' into HEAD
    |
    o 4838e49 create test3.txt
    |
    | & (merge) 5a001c6 new message
    |/
    @ f481b11 Merge commit '96d1c37a3d4363611c49f7e52186e189a04c531f' into HEAD
    ");

    let (stdout, _stderr) = git.run(&["diff", "master"])?;
    insta::assert_snapshot!(stdout, @"
    diff --git a/test2.txt b/test2.txt
    new file mode 100644
    index 0000000..4e512d2
    --- /dev/null
    +++ b/test2.txt
    @@ -0,0 +1 @@
    +test2 contents
    diff --git a/test3.txt b/test3.txt
    new file mode 100644
    index 0000000..a474f4e
    --- /dev/null
    +++ b/test3.txt
    @@ -0,0 +1 @@
    +test3 contents
    ");

    Ok(())
}

#[cfg(unix)]
#[test]
fn test_reword_skips_hidden_commits_whose_parents_stay() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.detach_head()?;
    let test1_oid = git.commit_file("test1", 1)?;
    let test2_oid = git.commit_file("test2", 2)?;
    let test3_oid = git.commit_file("test3", 3)?;
    git.run(&["checkout", &test1_oid.to_string()])?;
    git.branchless("hide", &["-r", &test2_oid.to_string()])?;

    // `test3` is requested but its parent `test2` isn't, so `test3` stays put
    // when only `test1` is changed.
    let options = replace_line_editor(&git, "create test1.txt", "new message")?;
    let (stdout, _stderr) = git.branchless_with_options(
        "reword",
        &["--hidden", &format!("{test1_oid} + {test3_oid}")],
        &options,
    )?;
    insta::assert_snapshot!(stdout, @"
    Attempting rebase in-memory...
    [1/1] Committed as: a912344 new message
    branchless: processing 1 rewritten commit
    branchless: running command: <git-executable> checkout a9123442e41e98219b4a376e8804edc08c27a23b --
    In-memory rebase succeeded.
    Reworded commit 62fc20d as a912344 new message
    ");

    Ok(())
}

#[cfg(unix)]
#[test]
fn test_reword_keeps_head_on_unchanged_branch() -> eyre::Result<()> {
    let git = make_git()?;

    if !git.supports_committer_date_is_author_date()? {
        return Ok(());
    }
    git.init_repo()?;
    git.detach_head()?;
    git.commit_file("test1", 1)?;
    git.run(&["branch", "feature"])?;
    git.commit_file("test2", 2)?;
    git.commit_file("test3", 3)?;
    git.run(&["checkout", "feature"])?;

    {
        let stdout = git.smartlog()?;
        insta::assert_snapshot!(stdout, @"
        O f777ecc (master) create initial.txt
        |
        @ 62fc20d (> feature) create test1.txt
        |
        o 96d1c37 create test2.txt
        |
        o 70deb1e create test3.txt
        ");
    }

    {
        let options = replace_line_editor(&git, "create test3.txt", "new message")?;
        let (stdout, _stderr) = git.branchless_with_options("reword", &[], &options)?;
        insta::assert_snapshot!(stdout, @"
        Attempting rebase in-memory...
        [1/1] Committed as: a8ca7b2 new message
        branchless: processing 1 rewritten commit
        branchless: running command: <git-executable> checkout feature --
        In-memory rebase succeeded.
        Reworded commit 70deb1e as a8ca7b2 new message
        ");
    }

    {
        // `HEAD` is still on `feature`, which wasn't moved.
        let stdout = git.smartlog()?;
        insta::assert_snapshot!(stdout, @"
        O f777ecc (master) create initial.txt
        |
        @ 62fc20d (> feature) create test1.txt
        |
        o 96d1c37 create test2.txt
        |
        o a8ca7b2 new message
        ");
    }

    Ok(())
}
