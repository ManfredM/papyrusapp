# Papyrus

**Write with an AI model, and keep your documents to yourself.**

Papyrus is a document app for the Mac. You describe what you want in a
conversation beside the page, and Papyrus writes and edits the document with
you: a plan, a letter, a report, an invitation. The documents live on your Mac.
They leave it only when you choose a cloud model or send one to someone.

![A campaign plan open in Papyrus, styled as Vermilion Press, with the conversation beside it](docs/readme-images/editor-light.jpg)

Download the signed app from [papyrusapp.net](https://papyrusapp.net).

## What Papyrus does

- **Writes in conversation.** Ask for a new section, a shorter version or a
  table, and the document changes in front of you. Every change is kept, so you
  can step back to an earlier version at any time.
- **Runs models on your Mac, or in the cloud if you like.** Papyrus can
  download a model and run it on your own Mac, with nothing sent anywhere. You
  can also add a key for OpenAI, Anthropic, Google Gemini, xAI and others and
  switch between models whenever you like.
- **Gives every document a style.** Seven styles come with Papyrus, from a
  quiet archive to an electric pop look, each in light and dark. You can change
  a style by describing what you want.
- **Keeps a library.** Your documents are kept in folders with previews, and you
  can search them or ask the library chat to find, create and organise them.
- **Shares directly.** Invite someone you know, then send them a document or
  ask for comments. Papyrus connects your Mac to theirs, signs what you send,
  and needs no account and no Papyrus server.

![The Library with documents in different styles](docs/readme-images/library.jpg)

![The Style workspace with the seven styles that come with Papyrus, each in light and dark](docs/readme-images/styles.jpg)

Papyrus follows your Mac's light or dark appearance, and so does the page:

![The same campaign plan in dark mode](docs/readme-images/editor-dark.jpg)

## About this repository

This repository is the published source of Papyrus releases. Each commit is the
source of the Papyrus release named in its message and tag, so the latest commit
matches the latest release. It is the open edition of the app: everything you
need to build and run Papyrus is here. Releases are made from a private
repository, and this one receives one snapshot per release.

## Licences

- The Papyrus app is licensed under the GNU Affero General Public License,
  version 3 only (`AGPL-3.0-only`). See [LICENSE](LICENSE) and
  [LICENSING.md](LICENSING.md).
- The open designs in `designs/` are licensed under the `MIT` licence. See
  [designs/LICENSE](designs/LICENSE).
- Third-party parts keep their own licences. See
  [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md), [LICENSES/](LICENSES/) and
  the Rust dependency inventory in
  [docs/rust-dependency-licenses.json](docs/rust-dependency-licenses.json).
- The copyright owner may also offer Papyrus under commercial terms. See
  [COPYRIGHT.md](COPYRIGHT.md).

Documents you create with Papyrus belong to you. No Papyrus licence applies to
them.

## Building Papyrus

You need Rust 1.100 or newer and Git. Clone the repository with its submodules,
then build the Papyrus server:

```sh
cargo build --locked --release
```

The program is written to `target/release/papyrus`. Run it and open the address
it prints.

The macOS app bundle is assembled by `scripts/package-macos.sh`. It also builds
the local model runtimes from `third_party/` and needs Xcode and an Apple
signing identity of your own.

## Taking part

Papyrus accepts issues only for now: bug reports, ideas, documentation and
configuration problems. Pull requests are not accepted. See
[CONTRIBUTING.md](CONTRIBUTING.md) and the
[Code of Conduct](CODE_OF_CONDUCT.md).

## Security

Please do not report security problems in a public issue. See
[SECURITY.md](SECURITY.md) for how to report them privately.
