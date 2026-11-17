# Flathub submission checklist

Walked through in M9 (2026-11-15) against Flathub's [requirements](https://docs.flathub.org/docs/for-app-authors/requirements), [MetaInfo guidelines](https://docs.flathub.org/docs/for-app-authors/metainfo-guidelines), [quality guidelines](https://docs.flathub.org/docs/for-app-authors/metainfo-guidelines/quality-guidelines), [linter](https://docs.flathub.org/docs/for-app-authors/linter) and [submission](https://docs.flathub.org/docs/for-app-authors/submission) pages. Submitting is not the goal yet; this records what is ready and what is left.

## Ready

| Requirement | State |
| --- | --- |
| App ID | `com.theoforger.Beacon`: three components, no code-hosting prefix, matching the metainfo `<id>`, the desktop file and the manifest file name. `https://theoforger.com` answers over HTTPS. |
| Licence | GPL-3.0-or-later in `<project_license>`, `LICENSE` at the root (flatpak-builder installs it to `share/licenses`), CC0-1.0 metadata. The name and icon use no GNOME branding. |
| Permissions | The narrowest that work, with portals for everything they cover; see Sandbox permissions in `decisions.md` (reviewed 2026-11-15). The PR has to explain each one: network (feeds, covers, directory, sync), PulseAudio (playback), Wayland with X11 fallback, IPC (for X11), DRI (GTK's renderer). |
| Offline build from source | `build-aux/cargo-sources.json` from `Cargo.lock`, `CARGO_NET_OFFLINE`, no binaries. |
| Runtime | GNOME 51; it must still be the latest GNOME runtime when submitted. |
| Linters | `appstreamcli validate` passes (one pedantic note, `cid-contains-uppercase-letter`, which every reverse-DNS ID with a capital has). `flatpak-builder-lint appstream` and `flatpak-builder-lint manifest` are clean. `appstreamcli check-syscompat`: desktop, tablet and handset compatible. |
| Desktop file and icon | Validated in CI; a scalable SVG and a symbolic icon are installed. |
| Name and summary | "Beacon" (6 characters); "Listen to podcasts" (18, imperative, no full stop, not the name). |
| Description | A paragraph and a seven-item feature list, translatable through `po/`. |
| Releases | 0.1.0 has release notes. |
| Developer, URLs, OARS, devices | `<developer id="com.theoforger">`; homepage, bug tracker and VCS URLs; a bare `oars-1.1` rating, as GNOME Podcasts has (the app shows podcast feeds the listener picks); `display_length` ≥ 360 and keyboard, pointing and touch support. |
| English | The whole UI, desktop file and metainfo are in English, with gettext for translations. |

## Left before submitting

| Requirement | What is needed |
| --- | --- |
| Final icon | The M9 item. Quality guidelines: square, not touching the canvas edges, no baked-in shadow, legible on light and dark. |
| Branding colours | `<branding>` with a light and a dark `primary` colour (`scheme_preference`), colourful, the dark one a darker muted version. Chosen from the final icon, so it waits for it. |
| Screenshots | None yet; the linter fails without them. 3 to 6, English, one `type="default"` first, each with a one-sentence caption without a full stop. Taken with GNOME's own window screenshot so the shadow and rounded corners show, the window at most 1000×700, default settings, a populated library (no empty states). `build-aux/screenshots.sh` does not qualify: Xvfb windows have no shadow or corners. Image URLs must point at a tag or commit, not a branch, so the repository has to be public. Suggested set: Shows grid, New, a podcast page with seasons, the details pane with chapters, Queue, Add with search results. |
| Tagged releases | No tags yet. Flathub asks for "a sustained commit history and standard release practices such as tagged versions". Tag 0.1.0 and set its `<release date>` to the tag's date (dates must not be in the future). |
| Domain verification | Serve the token Flathub gives at `https://theoforger.com/.well-known/org.flathub.VerifiedApps.txt`. |
| Generative AI policy | Flathub requires disclosing AI-generated code, docs and packaging, with which parts and roughly how much. The manifest submitted to Flathub must contain no AI-generated or AI-assisted content, and AI tools must not open the submission PR or write its description, commits or review replies. So the Flathub manifest (a `git` source with a tag and commit instead of this repository's `dir` source, and 4-space JSON) and the PR are written by hand. |
| The PR | Fork `flathub/flathub` with all branches, branch from `new-pr`, add the manifest and `cargo-sources.json`, open the PR against `new-pr` titled "Add com.theoforger.Beacon", then `bot, build`. |
