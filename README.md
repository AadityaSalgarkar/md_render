# MD_RENDER

[![ci](https://github.com/AadityaSalgarkar/md_render/actions/workflows/ci.yml/badge.svg)](https://github.com/AadityaSalgarkar/md_render/actions/workflows/ci.yml)
[![release](https://img.shields.io/github/v/release/AadityaSalgarkar/md_render?sort=semver)](https://github.com/AadityaSalgarkar/md_render/releases/latest)

Markdown, set like a book. A renderer for macOS and Linux built on Tauri 2 —
the Claudette theme in light and dark (more installable), a document index,
math, Mermaid, review comments, and a server mode that puts the same app in
your browser over SSH.

```bash
curl -fsSL https://aadityasalgarkar.github.io/md_render/install.sh | sh
```

**[Documentation](https://aadityasalgarkar.github.io/md_render/)** ·
[llms.txt](https://aadityasalgarkar.github.io/md_render/llms.txt) ·
[skills.md](https://aadityasalgarkar.github.io/md_render/skills.md)

![MD_RENDER in the browser in the Claudette Dark theme: three documents as tabs, the index, and an experiment plot](docs/assets/browser.png)

## Features

- Claudette, light and dark, built in: Source Serif on a white sheet, hairline
  code with a language pill, one clay accent. Fifteen more themes are
  packages in [themes/](themes/README.md), installed when wanted with
  `mdrender --install-theme NAME` (`mdrender --list-themes` shows them):
  - light: Warm Paper, Newsprint, Forest, Plain (bare Helvetica on white),
    Ponder (system sans with a violet accent), Paradigm (Literata in dark teal
    on warm stone);
  - dark: Midnight Ink, Nocturne, Evergreen;
  - light and dark, after Typora themes: Claude (Lora on ivory), Sonnet
    (Georgia, rust links, wavy highlights) and LaTeX (New Computer Modern,
    numbered sections, indented paragraphs, booktabs tables).

  Adding a theme is adding a folder with a `theme.json`; see
  [themes/README.md](themes/README.md). Credits are in
  [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
- Collapsible document index built from headings, with scroll-spy and a
  reading-progress bar
- Several files open as tabs, in the window or in the browser, each closable
  from the strip; a refresh control picks up markdown added to a directory
  after launch, and a closed tab stays closed until the file is opened again
- GitHub-flavored markdown, KaTeX math, Mermaid diagrams, highlighted code,
  local images resolved relative to the file
- Markdown written for MathJax renders as it does there: `\(…\)` and
  `\[…\]` delimiters, bare `\begin{align}` blocks, AMS equation numbering,
  `\label` and `\eqref`
- Split-pane editor with save, 30-second autosave, and save-on-close
- Review comments attached to selected passages, stored in the markdown
  itself, with clean export (`notes.md` → `notes.clean.md`). Open the comments
  pane and highlight a passage; double-click the comments button to keep
  capturing highlights while the pane is closed
- Quiz blocks: `<quiz>question <enumerate><option>…</option></enumerate></quiz>`
  renders a card whose options stay hidden until the eye button reveals them;
  an `<answer>…</answer>` inside (or anywhere) stays hidden until clicked,
  and a `<response></response>` inside is a box for a written answer that is
  saved back into the tag in the markdown file. Its "Add photo" button opens
  the camera on a phone, so a photo of handwritten working can be the answer
- Photos: the camera button below the theme picker adds a photo (the camera
  on a phone, a file picker elsewhere) to the end of the section in view.
  Photos are shrunk to a 1600px JPEG and saved in `<doc>.assets/` beside the
  markdown file (`lecture.md` → `lecture.assets/photo-20261229-153204.jpg`)
- Experiment plots: a `<plot>` block with a little JSON draws line, bar,
  spider, histogram and scatter charts from trackio (wandb-compatible)
  logs, with a dropdown of views ("loss/ce: train vs val", "val/loss by
  architecture") derived from the metric names, hover metadata and metric
  descriptions, theme colours, and live refresh while training writes.
  Keys logged as `P/mean` with `P/std`, `P/min` and `P/max` draw as one
  line with a mean ± std band and dashed min and max for a single run
- TikZ diagrams: a ```` ```tikz ```` fence (or `<tikz>` tag) compiles to SVG
  with a LaTeX engine built into the app (Tectonic), so TikZ, tikz-cd,
  pgfplots and circuitikz work with no TeX installation. Diagrams follow the
  theme, number with the plots as "Figure N", and are cached, so a reload is
  instant and only an edited diagram recompiles
- Server mode with full parity: editing and saving work in the browser too
- Markdown from the internet: `mdrender https://…/README.md` downloads the
  file (GitHub pages as raw content) and opens it like a local one
- An MCP server (`mdrender --mcp`) so agents can start and stop servers,
  open and close workspaces and tabs, read, write, comment on and export
  documents, focus a tab or switch the theme in the reader's browser, and
  list the runs and metrics of trackio projects to write plot blocks, and
  compile TikZ to check a diagram before writing it

## Install

One line — detects the platform, checks prerequisites, clones and runs
`make install` (no sudo; it stops with instructions if build tools are
missing):

```bash
curl -fsSL https://aadityasalgarkar.github.io/md_render/install.sh | sh
```

Or grab a build from
[Releases](https://github.com/AadityaSalgarkar/md_render/releases/latest) —
dmg for macOS; deb, rpm or AppImage for Linux. The macOS builds are unsigned:
right-click → Open the first time (or
`xattr -d com.apple.quarantine /Applications/MD_RENDER.app`).

Or by hand:

```bash
git clone https://github.com/AadityaSalgarkar/md_render
cd md_render
npm install
make install
```

`make install` detects the platform. On macOS it installs `MD_RENDER.app` and
the `~/bin/mdrender` wrapper; on Linux everything lands under `~/.local` and
`~/bin` — no root. Linux needs the webkit2gtk build deps; both need Rust
1.92 or newer, Node, and the libraries of the built-in TeX engine:

```bash
brew install icu4c freetype graphite2 harfbuzz libpng pkgconf          # macOS
sudo apt install libicu-dev libfontconfig1-dev libfreetype-dev \
  libgraphite2-dev libharfbuzz-dev libpng-dev zlib1g-dev                # Debian/Ubuntu
```

The first TikZ diagram on a machine downloads the TeX files it needs (a few
minutes, once); `mdrender --warm-tikz` does it ahead of time. See the
[install docs](https://aadityasalgarkar.github.io/md_render/#install) for the
package list, `PREFIX=`, and the deb/rpm/AppImage bundles.

To run the web app without compiling anything, on Linux or macOS, install
from Docker: `md-render` then runs the image published with each release
(about 200 MB, amd64 and arm64, the server only). The container sees only
the folders you name (a file's folder for a file) plus md-render's own state
and caches, at their real paths, so the `mdrender` command, joining a
running server and the MCP server work as with a native install. Naming a
folder the running server cannot see restarts it with that folder added and
its tabs reopened. On Linux, `--host ADDR` (a Tailscale address, say) runs a
separate server beside the 127.0.0.1 one, even on the same port.
On Linux the container shares the host network; on macOS its port is
published on 127.0.0.1 and the wrapper opens the browser. The desktop
window (`--app`) still needs the native app:

```bash
curl -fsSL https://aadityasalgarkar.github.io/md_render/install.sh | MDRENDER_DOCKER=1 sh
# or, in a checkout: make install-docker
```

It needs docker, git, node and npm. `MDRENDER_DOCKER_MOUNTS` names extra
directories to mount (for MCP tools that open files elsewhere); `MDRENDER_IMAGE` picks another image.
Re-running the install pulls the latest image.

Or run the container directly, serving a folder headless:

```bash
docker run --rm -p 127.0.0.1:9999:9999 -v "$PWD:/docs" ghcr.io/aadityasalgarkar/md_render
# or build it: docker build -t md-render .
```

The image has the TeX files baked in, so diagrams render offline. Mount
trackio databases at `/data/trackio` for plot blocks, and a volume at
`/cache` to keep rendered diagrams across containers.

### Shared machines and clusters (no Docker, no root)

On a cluster login node or any Linux box without WebKit, the installer puts
in the headless server prebuilt: a single download that needs no compiler,
root, Docker or `LD_LIBRARY_PATH`, and runs on any glibc 2.28+ x86_64 or
aarch64 Linux. It bundles the libraries the TeX engine links. Keep the
install and its caches on scratch storage rather than `$HOME`:

```bash
export MDRENDER_PREFIX=/scratch/$USER/md-render                         # install here
export XDG_STATE_HOME=$MDRENDER_PREFIX/state                            # server tokens
export XDG_CACHE_HOME=$MDRENDER_PREFIX/cache                            # TeX files, diagrams
export XDG_CONFIG_HOME=$MDRENDER_PREFIX/config                          # saved remote documents
curl -fsSL https://aadityasalgarkar.github.io/md_render/install.sh | MDRENDER_SERVER=1 sh
$MDRENDER_PREFIX/bin/mdrender --port 9999 ~/project                     # serve
```

Then reach it from your laptop with `ssh -L 9999:127.0.0.1:9999 <host>` (or
`ssh -O forward -L 9999:127.0.0.1:9999 <host>` on an open master connection)
and open http://127.0.0.1:9999/. Without `--port`, the server takes 9999 or
the next free port; another user's md-render on the same node is skipped.
Finer-grained variables: `TECTONIC_CACHE_DIR` (TeX files),
`MDRENDER_TIKZ_CACHE` (diagrams), `MDRENDER_REMOTE_DIR`, `MDRENDER_SAVED_DIR`,
and `TRACKIO_DIR`.

If the machine cannot reach GitHub, download
`md-render-server-<version>-linux-<arch>.tar.gz` from
[Releases](https://github.com/AadityaSalgarkar/md_render/releases/latest),
copy it over, and install it with `MDRENDER_TARBALL=<file>`. TikZ diagrams
need the system's CA certificates for the TeX engine's first download.
`MDRENDER_SERVER=build` compiles the server instead (`make install-server`,
Rust 1.92+): it finds the TeX libraries through `PKG_CONFIG_PATH` and records
their directories in the binary. Where Apptainer is allowed,
`apptainer run docker://ghcr.io/aadityasalgarkar/md_render` runs the image.

To make it the macOS default for markdown:
`brew install duti && duti -s com.mdrender.app .md all`

## Use

```bash
mdrender notes.md           # serve it and open the browser
mdrender a.md b.md ./docs   # several files and a directory — tabs
mdrender                    # the current directory
mdrender --app notes.md     # the desktop window instead
mdrender --port notes.md    # serve in the foreground, no browser (headless)
mdrender --mcp              # MCP server over stdio, for agents
mdrender https://github.com/anthropics/skills/blob/main/README.md   # from the internet
```

The default starts a server on port 9999 (or joins the one already there),
opens the first document in your browser, and returns with the server left
running in the background. Directory arguments contribute every markdown
file beneath them. The window and the server take the same arguments and
open the same tabs.

A URL is downloaded under `/tmp/md-render/remote` and opened from there, in
the window or the browser. GitHub file pages are fetched as their raw
content, and every file from one repository lands in one place, so
`mdrender --port` on two files of a repository gives one workspace named
after it. Naming a URL again re-opens the same tab; the refresh control (or
the MCP `refresh` tool) downloads it again.

`/tmp` gets cleared by the system, so an edit you save to a remote document
is also kept under `~/.config/mdrender/temp_files/` in the same layout. That
saved copy is what opens the next time you name the URL, and what a refresh
restores, so your edits win over upstream until you delete the saved copy.

## Server mode

```
$ mdrender notes.md ./docs
serving 4 files on http://127.0.0.1:9999
  http://127.0.0.1:9999/project/
    notes.md
  http://127.0.0.1:9999/docs/
    api.md
    guide/setup.md
    guide/usage.md
opening http://127.0.0.1:9999/project/?doc=1 in the browser
(server running in the background, pid 4242)
```

The port defaults to 9999, falling forward to the next free port when
another program holds it (`--port 8080` pins one). Each directory — or a
file's parent directory — becomes a workspace at
`http://127.0.0.1:9999/<dirname>/` with its own tabs; the root URL redirects
to the only workspace, or lists them all. Everything works as in the window,
including editing and saving back to disk. Running the command again while a
server holds the port adds the files as tabs (and new directories as
workspaces) and focuses the browser on the first of them.

`--port` is the same server in the foreground: the banner stays on screen,
ctrl-c stops it, and no browser is opened — for headless machines and
scripts. `MDRENDER_BROWSER` names the opener the default mode uses (empty
disables it); `MDRENDER_FOREGROUND=1` keeps the default mode in the
foreground too.

Reading a document on a headless machine — the reason the mode exists:

```bash
ssh -L 9999:127.0.0.1:9999 my-server
mdrender --port ~/notes.md           # on the server
```

The server binds loopback by default, reads and writes only the documents it
was told to open, serves images only from their directories, and gates every
write behind a token injected into the page it serves. Details in the
[security notes](https://aadityasalgarkar.github.io/md_render/#security).

## Claude Code integration

MD_RENDER ships an MCP server that drives the `--port` mode, so an agent can
do everything a reader does by hand in the browser. Register it once:

```bash
claude mcp add mdrender -- mdrender --mcp
```

or in a project's `.mcp.json`:

```json
{ "mcpServers": { "mdrender": { "command": "mdrender", "args": ["--mcp"] } } }
```

Tools: `list_servers`, `start_server`, `stop_server`; `list_workspaces`,
`open_directory`, `close_workspace`; `list_tabs`, `open_tab`, `close_tab`,
`refresh`; `read_document`, `write_document`, `add_comment`, `export_clean`;
`focus_tab`, `set_theme`. Every result names the URL to hand the human, and
an open browser follows within a few seconds — a tab the agent opens
appears, a tab it focuses comes to the front. `make install` puts the
bundled server at `~/.local/share/md-render/mcp/index.js`; it needs `node`.

A PostToolUse hook can also open plan files in the desktop window the moment
Claude Code writes them, and
[skills.md](https://aadityasalgarkar.github.io/md_render/skills.md) is a
drop-in skill covering both. Hook script and settings in the
[docs](https://aadityasalgarkar.github.io/md_render/#claude).

## Development

```bash
npm run tauri:dev    # Tauri window + Vite dev server
npm run tauri:build  # production build and bundles
npm run dev          # frontend only, in a browser
npm run build:mcp    # bundle the MCP server into mcp/dist/index.js
make test            # Rust + frontend + MCP test suites
npm run lint
```

React 18 + TypeScript + Vite; react-markdown with remark-gfm, remark-math,
rehype-katex, rehype-highlight, rehype-raw; Tauri 2 with an axum server for
`--port`. Tests drive the real binary over real HTTP.

Commits follow [Conventional Commits](CONTRIBUTING.md); releases are cut
automatically by release-please, which keeps the three version files and
[CHANGELOG.md](CHANGELOG.md) in sync.

```
src/                 # React frontend
  components/        # Preview, Editor, TabBar, TableOfContents, ThemePicker, CommentPane
  lib/               # backend abstraction, theme registry, comments, image paths
  test/              # Vitest suites, including end-to-end server tests
src-tauri/src/       # Rust: lib.rs (commands), cli.rs, server.rs, attach.rs, state.rs,
                     #   experiments.rs (trackio), tikz.rs (TikZ via Tectonic)
themes/              # installable theme packages (themes/README.md)
mcp/                 # MCP server (TypeScript), bundled by `npm run build:mcp`
bin/mdrender         # cross-platform wrapper
docs/                # documentation site (GitHub Pages), llms.txt, skills.md
```

Note: plain `cargo build --release` emits `target/release/app`, which expects
the dev server and shows a blank window. The usable binary is
`target/release/md-render`, from `npm run tauri:build`.

## License

MIT
