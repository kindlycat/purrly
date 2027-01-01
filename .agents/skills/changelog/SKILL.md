---
name: changelog
description: Write or update the changelogs of Purrly, CHANGELOG.md for the desktop app and mobile/CHANGELOG.md for the mobile apps, from the commits since the last release. Use whenever a changelog or release notes have to be written, checked or prepared for a version.
---

# Write the changelogs

`CHANGELOG.md` is for the desktop app, `mobile/CHANGELOG.md` for the iOS and Android apps. The release workflows publish the section of a version as its release notes, so write for users, not developers. Update both, unless the user names one.

## Collect

1. List the commits since the last release of each app: `make changes-desktop` and `make changes-mobile`. `since=<tag>` starts from another release: for a stable version after betas, from the last stable one. A mobile app without a release yet lists all its commits; its section then describes what the app can do, not each commit.
2. Read what `## Unreleased` already says. Keep its lines, also those the user reworded, unless they are no longer true.
3. Where the title of a commit does not tell what users notice, read it with `git show`. Do not guess.

## Choose

- Changes in `crates/purrly-core` are in both lists. Put each into the changelog of every app where users notice it: one that only the mobile apps use so far does not belong to the desktop app. Check who calls it if unsure.
- Changes in `crates/purrly-ffi` and `mobile/` go only into the mobile one, those in `src/` only into the desktop one.
- Leave out what users do not notice: refactoring, tests, CI, builds, docs, and code moved to the core.
- Leave out fixes of something that no release had yet. Join commits that make one feature into one line.

## Write

- Under `## Unreleased`, in this order, without empty ones: `### New`, `### Improved`, `### Changed` for what works differently or is gone, `### Fixed`.
- One line per change, the most important first. Say what the user can do or what is better now, in plain words and the present tense, with a full stop. No commit hashes, names of code, or links to pull requests.
- In the mobile changelog, name the system if a change is only in one: "On Android, ...".

## Prepare a version

Only when the user names a version to release:

- Rename `## Unreleased` to `## <version>`, exactly as in the tag without `v` or `mobile-v`, without a date: the workflows look for that line. Newest first. Add a new `## Unreleased` with the next change, not before.
- For a stable version, join the sections of its betas into its own and remove them. Leave out what was fixed between the betas.
- Do not change the sections of other released versions.
- Check the result: `scripts/release-notes.sh <changelog> <version>` prints the notes.

At the end, show the user the lines you added or changed, and name commits you were unsure about. Do not commit, tag or publish unless asked.
