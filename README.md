# regulad/codebook: build branch

This branch holds only the build pipeline. The source is upstream
[Codebook](https://github.com/blopker/codebook), with changes of regulad's that
upstream hasn't released merged into a combo branch, `combo/154-project-relative`:

- `custom-dictionaries`: blopker/codebook#154, word lists from local files as
  dictionaries, by Mayrom Rabinovich, ported onto Codebook's `main`.
- `project-relative-dictionaries`, on top of it: `relative_to = "project"`, so
  that one definition in the global configuration finds a word list in each
  project.

`.github/workflows/build.yml` builds the combo for the six targets of Codebook's
own releases, on native runners, and publishes them as a release of this
repository on a manual run with `release` ticked. Until Codebook releases both
changes, regulad/dotfiles installs that release on Windows, through the
`regulad_patched` scoop bucket, and regulad/tap builds the same commit from
source, as homebrew-core's formula does.
