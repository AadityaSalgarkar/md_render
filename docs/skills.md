---
name: mdrender
description: Render markdown for a human using MD_RENDER — open files in the desktop app, or serve them as browser tabs over HTTP from any machine, including headless ones, and drive the served tabs through its MCP server. Use when asked to preview, render, or "open" a markdown file, to make markdown on a remote host readable locally, or to open, close, focus or comment on documents the human is reading.
---

# Rendering markdown with MD_RENDER

MD_RENDER displays markdown with book typography: themes, a heading index,
KaTeX math, Mermaid diagrams, highlighted code, and review comments. One
binary, two modes — a desktop window and an HTTP server with the same
capabilities. The CLI entry point is the `mdrender` wrapper (usually on PATH
at `~/bin/mdrender`).

## Open files for the human

```bash
mdrender notes.md               # serve it and open the human's browser on it
mdrender a.md b.md ./docs       # several files and a directory -> tabs
mdrender --app notes.md         # the desktop window instead
```

The default starts a server on port 9999 (or joins one already running),
opens the first document in the browser, prints the workspace URLs and
returns with the server left running in the background. Directory arguments
contribute every `.md`/`.markdown` beneath them. `--app` opens the desktop
window instead, detached.

A URL works wherever a path does, in every mode:

```bash
mdrender https://github.com/anthropics/skills/blob/main/README.md
mdrender --port https://raw.githubusercontent.com/o/r/main/docs/guide.md
```

The document is downloaded under `/tmp/md-render/remote` (GitHub file pages
as their raw content; files of one repository share one directory, so they
share one workspace named `github.com-OWNER-REPO`) and opened from there.
Naming the URL again re-opens the same tab; a refresh downloads it again.
Saving an edit to a remote document also keeps a copy under
`~/.config/mdrender/temp_files/` (same layout; `MDRENDER_SAVED_DIR`
overrides), and that copy is what opens and what a refresh restores from
then on — delete it to get back to upstream. Relative images inside a remote
document do not resolve.

## Serve in the foreground (works headless)

```bash
mdrender --port notes.md ./docs     # default port 9999 (auto-falls forward)
mdrender --port 8080 notes.md       # explicit port (1-65535)
```

The same server as the default mode, kept in the foreground with no browser
opened: it prints the workspace URLs and blocks until ctrl-c, so run it in
the background if you need your shell back. Each directory (or a file's
parent directory) becomes a workspace at `http://127.0.0.1:9999/<dirname>/`
with its own tab set. No display is required, so it works on servers; the
human reads it through an SSH forward:

```bash
ssh -L 9999:127.0.0.1:9999 host   # run on the human's machine
```

**Adding tabs:** running `mdrender extra.md` (or `mdrender --port extra.md`)
while a server already holds the port does not fail — it hands `extra.md` to
the running server as a new tab and exits. Open browsers pick it up within a
few seconds; the default mode also focuses the browser on it.

**Closing tabs:** every tab has a ✕ in the strip (window and browser alike).
A closed file does not come back on refresh; re-open it by naming it again
(`mdrender extra.md`, or `mdrender --app extra.md` for the window), or with
the MCP `open_tab` tool, which also keeps it in its original workspace.

## Driving the server from an agent (MCP)

`mdrender --mcp` is an MCP server over stdio. Register it once
(`claude mcp add mdrender -- mdrender --mcp`, or `.mcp.json` with
`{"command": "mdrender", "args": ["--mcp"]}`) and use its tools instead of
shelling out; every result carries the URL to give the human, and an open
browser follows within about 3 seconds.

| Need | Tool |
|---|---|
| Which servers are running, on which ports | `list_servers` |
| Serve files/directories/URLs (or add to a live server) | `start_server {paths, port?, host?}` |
| Stop a server | `stop_server {port}` |
| Workspaces and their URLs | `list_workspaces`, `open_directory {path}`, `close_workspace {workspace}` |
| Tabs | `list_tabs {workspace?}`, `open_tab {path, workspace?}` (path may be a URL), `close_tab {id \| path}`, `refresh {workspace?}` |
| Content | `read_document {id \| path}`, `write_document {path, content}` |
| Review | `add_comment {path, passage, comment}`, `export_clean {path}` |
| The reader's browser | `focus_tab {id \| path}`, `set_theme {theme, workspace?}`, `list_themes` |

`port` is optional everywhere: with one live server it is inferred, with
several the error lists them. `open_tab` puts a file back into the most
specific workspace that contains it (a closed `docs/guide/setup.md` returns
to `docs` as `guide/setup.md`). `write_document` and `add_comment` only touch
files that are open as tabs; an open browser re-reads a changed file within
30 seconds unless it holds unsaved edits, and `focus_tab` makes it reload at
once. `set_theme` accepts the built-in `claudette` and `claudette-dark`
plus the ids of installed theme packages; `list_themes` names them. Other
themes (`warm-paper`, `midnight-ink`, `newsprint`, `forest`, `nocturne`,
`evergreen`, `plain`, `ponder`, `paradigm`, and the light/dark pairs
`claude`, `sonnet`, `latex`) need installing first: ask the user to run
`mdrender --install-theme NAME`, or run it yourself when you have a shell
(it writes to `~/.config/md-render/themes`), then reload the page.

### Without MCP: the HTTP API

The server also answers plain HTTP on its port:

```bash
curl http://127.0.0.1:9999/api/health         # {"app":"md-render",...}
curl http://127.0.0.1:9999/api/workspaces     # workspace names and dirs
curl http://127.0.0.1:9999/api/files          # tab list with ids and workspace (?ws= scopes, ?refresh=true rescans)
curl http://127.0.0.1:9999/api/file?id=0      # one document's content
curl "http://127.0.0.1:9999/api/view?ws=docs" # what the workspace's pages should show
```

Mutations need `Authorization: Bearer <token>` with the token from
`$XDG_STATE_HOME/md-render/servers/<port>.json` (falls back to
`~/.local/state/...`, mode 0600, so only same-user processes can read it):
`PUT /api/file {path, content}`, `POST /api/documents {paths, ws?}`,
`DELETE /api/file?id=N`, `DELETE /api/workspaces?name=X`,
`PUT /api/view {ws, doc?, theme?}`, `POST /api/export {path, content}`,
`POST /api/shutdown`.

## Math written for MathJax

Documents from MathJax sites render as they do there: `\(…\)` and `\[…\]`
delimiters, bare `\begin{align}` / `\begin{equation}` blocks, AMS numbering
(one number per equation or per align row; `\nonumber` suppresses),
`\label{key}` and `\eqref{key}` all work. Use `$…$` / `$$…$$` and starred
environments as usual when numbers are not wanted. Claudette, and the
installable `plain`, `ponder`, `paradigm` and `latex` themes, show display
math on the page rather than in a panel, as those blogs and papers do.

## Quiz blocks

When generating study or review material, this markup renders as a quiz card
whose options stay hidden until the reader clicks the eye button:

```html
<quiz>Which planet is largest?
<enumerate>
<option>Mars</option>
<option>Jupiter</option>
</enumerate>
<answer>Jupiter — by a wide margin.</answer>
</quiz>
```

The `<answer>` stays hidden until the reader clicks "Show answer" —
independently of the options — and also works standalone outside a quiz.

For a question the reader answers in their own words, put an empty
`<response></response>` in the quiz. It renders as a text box; when the
reader saves, their text is written into the tag in the markdown file, so you
can read the file back and respond to what they wrote:

```html
<quiz>Why does the validation loss rise while the training loss falls?
<response></response>
<answer>The model is overfitting: it fits noise in the training set.</answer>
</quiz>
```

A `<response>` works with or without `<enumerate>` options (with them, the
reader explains their choice). Text you put inside the tag shows up in the
box, so you can also pre-fill or correct an answer by editing the file.

The box also has an "Add photo" button (the camera, on a phone). A photo is
saved beside the document in `<doc>.assets/` and its image link is added to
the answer, so a response can contain lines like
`![photo](lecture.assets/photo-20261229-153204.jpg)`. Open that file to see
the reader's handwritten working. The toolbar has the same camera button for
adding a photo to the end of whichever section is in view.

## Experiment plots

A `<plot>` block draws a chart from a trackio experiment database
(wandb-compatible logs; one SQLite file per project under `$TRACKIO_DIR`,
default `~/.cache/huggingface/trackio/<project>.db`). Write JSON inside the
tag (or a ```` ```plot ```` fence); the reader gets the chart, a legend that
toggles series, a dropdown of views and hover values.

Workflow: call `list_projects`, then `list_runs` (runs, metric keys, config
keys that group runs, and `suggested_views`: the dropdown the reader will
see), write the block, and call `read_metrics` for numbers to quote in prose.

```html
<plot>
{
  "plot_type": "line",
  "source": { "project": "distill" },
  "runs": "^exp_",
  "metrics": "^(train|val)/loss/",
  "descriptions": {
    "*/loss/ce": "Cross entropy of the prediction on that split.",
    "*/loss/kl_teacher_student": "KL divergence between teacher and student logits."
  },
  "views": [
    { "name": "exp_1: loss components", "runs": "^exp_1$", "metrics": "^train/loss/", "group_by": "metric" },
    { "name": "val/loss/ce by architecture", "metrics": "^val/loss/ce$", "group_by": "config:model.arch" }
  ],
  "default_view": "val/loss/ce by architecture",
  "y": { "smoothing": 0.6 },
  "title": "Distillation losses",
  "caption": "Distillation lowers validation cross entropy for every architecture; the KL term stops helping after step 20."
}
</plot>
```

- `plot_type`: `line` (metric against step, time or elapsed), `bar` (one
  number per run from `summary`: `last`, `best`, `min`, `max`, `mean`,
  `first`), `spider` (several metrics per run, axes scaled with
  `"normalize": "minmax"`), `histogram` (`bins`, `density`), `scatter`
  (`"scatter": {"x": "config:model.n_params" or a metric, "y": metric,
  "per": "run" | "step", "log_x", "labels": "always"}`).
- `source`: `{"project": NAME}` or `{"db": PATH}`, relative to the markdown
  file. In server mode the database must be in the trackio directory or in a
  served folder.
- `runs` and `metrics`: a regex or a list of exact names. Keys starting with
  `_` are hidden unless listed.
- `items`: explicit series, each `{run, metric, legend_name, metadata, style:
  {color, dash, width, points}}`; `metadata` shows on hover. They form the
  "Series" view, which opens first.
- `views`: named entries for the dropdown, each with `runs`, `metrics`,
  `group_by` (`run`, `metric`, `none`, `config:<dotpath>`, or
  `run:<regex with one capture>`), `legend` (`{run}`, `{metric}`, `{group}`,
  `{config:<dotpath>}`), `x`, `y`.
- Without `views`, the dropdown is derived from `split/family/name` keys:
  "loss/ce: train vs val", "train/loss components", "val/loss/ce across
  runs", "val/loss/ce by model.arch". Name keys consistently for good views.
- Spread statistics: log a per-step distribution as `P/mean` with any of
  `P/std`, `P/min` and `P/max` beside it (`train/reward/mean`,
  `train/reward/std`, `train/reward/min`, `train/reward/max`; `avg` and
  `stddev` work too, but only with `/`: `reward_mean` and `reward_std` stay
  separate lines). A line plot then draws the group as one series. For a
  single run that is the mean as the line, a faint band of mean ± std and
  faint dashed min and max lines, in one colour, with `0.89 ± 0.23 (min
  0.30, max 1.37)` on hover. With several runs only the means are drawn, so
  give a single-run view (`"runs": ["ppo_1"]`) when the spread matters.
  The block's `metrics` must admit the partner keys (`"^train/reward/"`
  does, `"^train/reward/mean$"` does not). The dropdown keeps a chart for
  `P/std` but none for `P/min` or `P/max`. `"bands": false` draws every key
  as its own line again.
- `caption`: the lesson the plot teaches, printed under the chart as
  "Figure N: …" (numbered in document order), like a figure caption in a
  paper. Write one or two sentences that state the finding with its
  numbers, not a description of the axes: "exp_2 reaches the lowest
  validation loss (0.55 vs 0.77) but not the best accuracy". Get the
  numbers from `read_metrics`. Inline markdown and `$math$` work. Give
  every plot one.
- `descriptions`: what each metric means, by exact key or glob (`*` is one
  path segment, `**` any depth); shown only on hover over the legend, the
  key caption and the table when one is shown.
- Also: `x` (`axis`, `range`, `label`), `y` (`scale`: `log`, `smoothing`
  0 to 0.99, `range`), `max_points` (1500), `refresh` (`"auto"` polls every
  15 s while the database changed in the last ten minutes; seconds; or 0),
  `height`, `legend` (`auto`, `bottom`, `right`, `none`), `table` (the per-series
  summary table shows by itself up to 150 rows; `true` always, `false` never), `bands` (default
  `true`; see spread statistics above), `id` (remember the reader's view).
- A mistake renders an error card with the message, so check the reader
  after writing.

## TikZ diagrams

A ```` ```tikz ```` fence (or a `<tikz>…</tikz>` tag) compiles to an SVG
figure with the LaTeX engine built into mdrender: no TeX installation is
needed. Write one or more `tikzpicture` (or `tikzcd`) environments, with
optional header lines first. They are TeX comments, so the block stays
valid LaTeX:

````markdown
```tikz
%! packages: pgfplots
%! libraries: arrows.meta, positioning
%! caption: The decoder only sees $z$, so everything it needs must pass through the bottleneck.
\begin{tikzpicture}[node distance=2.4cm, box/.style={draw, rounded corners, minimum width=2cm}]
  \node[box] (enc) {encoder};
  \node[box, right=of enc] (dec) {decoder};
  \draw[-Stealth] (enc) -- node[above] {$z$} (dec);
\end{tikzpicture}
```
````

- `%! packages:` loads packages (`pgfplots`, `tikz-cd`, `circuitikz`, …;
  `[opts]{name}` for options). pgfplots gets `compat=1.18` unless the
  preamble sets it.
- `%! libraries:` loads TikZ libraries; `%! preamble:` adds a line to the
  preamble (repeatable).
- `%! caption:` is the lesson of the figure, printed under it as
  "Figure N: …" and numbered together with plots. Inline markdown and math
  work.
- A whole `\documentclass … \end{document}` is also accepted, for full
  control.
- Leave colours out unless they carry meaning: black follows the theme's
  text colour and white the figure background, so diagrams read in dark
  themes too.
- Check a diagram with the MCP tool `render_tikz` before writing it into a
  document: it returns the TeX error lines when the diagram does not
  compile. Compiled diagrams are cached, so the reader sees them at once.
- A diagram that computes for more than 20 seconds is stopped. The first
  diagram on a machine downloads TeX files (minutes, once);
  `mdrender --warm-tikz` does that ahead of time.

## Review comments

Comments are stored inline in the markdown as
`<chat><comment>...</comment></chat>` blocks after the passage they discuss.
To read a document without them, strip those blocks — or use the app's
"Export clean .md", which writes `NAME.clean.md` beside the file.

## Notes

- Ports outside 1–65535 are rejected with an error (there is no clamping).
- The server binds `127.0.0.1` by default; `--host 0.0.0.0` exposes file
  contents, editing and experiment logs to the network — do not pass it unless the human
  asked.
- The server reads and writes only the documents it was told to open;
  images only from those documents' directories; experiment databases
  (read-only) from the trackio directory and the served folders.
- If `mdrender` is missing, install it:
  `curl -fsSL https://aadityasalgarkar.github.io/md_render/install.sh | sh`.
  On a cluster login node or other machine without root, Docker or WebKit,
  this installs the prebuilt headless server (`MDRENDER_SERVER=1` forces it).
  Set `MDRENDER_PREFIX` to a scratch folder, and `XDG_STATE_HOME`,
  `XDG_CACHE_HOME` and `XDG_CONFIG_HOME` under it, when `$HOME` is small. Then
  tell the human to forward the port: `ssh -L PORT:127.0.0.1:PORT <host>`.
- On a shared machine, leave out `--port`: the server picks a free port and
  skips other users' servers. Read the URL it prints.
