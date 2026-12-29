import { invoke, convertFileSrc } from '@tauri-apps/api/core'
import { dirname } from './resolveImageSrc'
import {
  ExperimentsError,
  type ExperimentsApi,
  type ProjectsResponse,
  type RunsResponse,
  type SeriesResponse,
} from './plots/types'
import { serverExperiments } from './plots/http'
import { TikzError, serverTikz, type TikzApi, type TikzRendered } from './tikz'
import { checkPackages, rewriteThemeUrls, type LoadedPackage, type RawPackage } from './themePackages'

export { serverExperiments }

/** One open document — a tab. */
export interface DocumentMeta {
  id: string
  label: string
  path: string
}

export interface DocumentBody extends DocumentMeta {
  baseDir: string
  content: string
}

/**
 * What the server would like this workspace's pages to show: a tab to focus
 * and a theme to wear, set by tooling outside the browser. `seq` climbs on
 * every change so the page applies each command once.
 */
export interface ViewState {
  doc: string | null
  theme: string | null
  seq: number
}

/**
 * Where the app is running:
 * - `desktop` — the Tauri shell, with filesystem access. Also the fallback in a
 *   plain browser, where the Tauri calls simply fail and the app drops back to
 *   the draft held in localStorage.
 * - `server`  — a browser talking to `md-render --port`, with the same
 *   capabilities as the desktop app.
 */
export type BackendMode = 'desktop' | 'server'

export interface Backend {
  mode: BackendMode
  /** Whether the UI may offer editing and saving. */
  writable: boolean
  listDocuments(): Promise<DocumentMeta[]>
  /** Rescan the original path arguments, picking up documents added since. */
  refreshDocuments(): Promise<DocumentMeta[]>
  /** Close a tab; resolves to the updated document list. */
  closeDocument(id: string): Promise<DocumentMeta[]>
  readDocument(id: string): Promise<DocumentBody>
  /** Turn an absolute image path into something the page can load. */
  assetUrl(path: string): string
  readFile(path: string): Promise<string>
  writeFile(path: string, content: string): Promise<void>
  /**
   * Save a photo into `<doc stem>.assets/` beside the document at `docPath`.
   * Resolves to the link to write into the document, relative to its folder.
   */
  saveImage(docPath: string, image: Blob, name: string): Promise<string>
  exportMarkdown(path: string, content: string): Promise<string>
  getLaunchFile(): Promise<string | null>
  /** The view the server is asking for; `null` where nothing can ask. */
  getViewState(): Promise<ViewState | null>
  /** Read-only access to trackio experiment databases, for `<plot>` blocks. */
  experiments: ExperimentsApi
  /** Compiles TikZ blocks to SVG. */
  tikz: TikzApi
  /** Installed theme packages (themes/README.md), checked, with their stylesheets. */
  listThemes(): Promise<LoadedPackage[]>
}

export function isTauri(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window
}

/** Token the server injected into the page; required for anything that writes. */
function serverToken(): string {
  if (typeof window === 'undefined') return ''
  return window.__MD_RENDER_TOKEN__ ?? ''
}

/**
 * Workspace this page is scoped to, injected by the server alongside the
 * token. Empty when absent (older pages, tests), which means "everything".
 */
export function serverWorkspace(): string {
  if (typeof window === 'undefined') return ''
  return window.__MD_RENDER_WORKSPACE__ ?? ''
}

/** Tauri shell. */
export function desktopBackend(): Backend {
  const asMeta = (documents: Array<{ id: number; label: string; path: string }>) =>
    documents.map((doc) => ({
      id: String(doc.id),
      label: doc.label,
      path: doc.path,
    }))

  const listDocuments = async (): Promise<DocumentMeta[]> =>
    asMeta(
      await invoke<Array<{ id: number; label: string; path: string }>>('list_documents'),
    )

  return {
    mode: 'desktop',
    writable: true,
    listDocuments,
    refreshDocuments: async () =>
      asMeta(
        await invoke<Array<{ id: number; label: string; path: string }>>(
          'refresh_documents',
        ),
      ),
    closeDocument: async (id) =>
      asMeta(
        await invoke<Array<{ id: number; label: string; path: string }>>(
          'remove_document',
          { id },
        ),
      ),
    readDocument: async (id) => {
      const documents = await listDocuments()
      const document = documents.find((doc) => doc.id === id)
      if (!document) throw new Error(`no document with id ${id}`)
      const content = await invoke<string>('read_file', { path: document.path })
      return { ...document, baseDir: dirname(document.path), content }
    },
    assetUrl: (path) => {
      try {
        return convertFileSrc(path)
      } catch {
        return path
      }
    },
    readFile: (path) => invoke<string>('read_file', { path }),
    writeFile: (path, content) => invoke<void>('write_file', { path, content }),
    saveImage: async (docPath, image, name) => {
      const data = Array.from(new Uint8Array(await image.arrayBuffer()))
      return invoke<string>('save_image', { docPath, name, data })
    },
    exportMarkdown: (path, content) =>
      invoke<string>('export_markdown', { path, content }),
    getLaunchFile: () => invoke<string | null>('get_launch_file'),
    getViewState: async () => null,
    experiments: desktopExperiments(),
    listThemes: async () => {
      if (!isTauri()) return []
      const raw = await invoke<RawPackage[]>('list_themes')
      return checkPackages(raw, (pkg) => ({
        css: async () => {
          const css = await invoke<string>('read_theme_css', { package: pkg.package })
          return rewriteThemeUrls(css, (relative) => convertFileSrc(`${pkg.dir}/${relative}`))
        },
      }))
    },
    tikz: {
      render: async (source) => {
        if (!isTauri()) {
          throw new TikzError('unavailable', 'TikZ diagrams need mdrender to compile them. Open this document with mdrender.')
        }
        try {
          return await invoke<TikzRendered>('render_tikz', { source })
        } catch (raw) {
          throw TikzError.from(raw)
        }
      },
    },
  }
}

/** The Tauri commands reject with the same `{error, message}` object the server sends. */
function desktopExperiments(): ExperimentsApi {
  const call = async <T>(command: string, args?: Record<string, unknown>): Promise<T> => {
    if (!isTauri()) {
      throw new ExperimentsError(
        'unavailable',
        'Experiment data is not available here. Open this document with mdrender to see the plot.',
      )
    }
    try {
      return await invoke<T>(command, args)
    } catch (raw) {
      throw ExperimentsError.from(raw)
    }
  }
  return {
    listProjects: () => call<ProjectsResponse>('list_experiment_projects'),
    listRuns: (source, baseDir) =>
      call<RunsResponse>('list_experiment_runs', { source, baseDir: baseDir ?? null }),
    fetchSeries: (request) =>
      call<SeriesResponse>('fetch_experiment_series', {
        source: request.source,
        baseDir: request.baseDir ?? null,
        request: {
          runs: request.runs,
          keys: request.keys,
          max_points: request.maxPoints,
          keep_duplicate_steps: request.keepDuplicateSteps ?? false,
          if_version: request.ifVersion,
        },
      }),
  }
}

/** A document as the server lists it; ids are numbers on the wire. */
interface ServerDocument {
  id: number
  label: string
  path: string
}

/** The body of a successful server answer. Callers check `response.ok` first. */
async function readJson<T>(response: Response): Promise<T> {
  /* SAFETY: the server (src-tauri/src/server.rs) answers every /api route with
     the JSON shape named at the call site, and the serverMode tests pin those
     shapes against the real binary. */
  return (await response.json()) as T
}

function toDocumentMeta(documents: ServerDocument[]): DocumentMeta[] {
  return documents.map((doc) => ({ id: String(doc.id), label: doc.label, path: doc.path }))
}

/**
 * Browser talking to the headless server.
 *
 * `base` is empty in the browser, where same-origin relative URLs are right.
 * Tests pass an absolute origin so they can drive a real server process.
 */
export function serverBackend(base = ''): Backend {
  const fetchDocuments = async (params: URLSearchParams): Promise<DocumentMeta[]> => {
    const workspace = serverWorkspace()
    if (workspace) params.set('ws', workspace)
    const query = params.toString()
    const response = await fetch(`${base}/api/files${query ? `?${query}` : ''}`)
    if (!response.ok) throw new Error(`could not list documents (${response.status})`)
    return toDocumentMeta(await readJson<ServerDocument[]>(response))
  }

  return {
    mode: 'server',
    // Full parity with the desktop app: editing, saving and exporting all work.
    // Writes are limited to the documents the server was told to open and carry
    // the injected token.
    writable: true,
    listDocuments: () => fetchDocuments(new URLSearchParams()),
    refreshDocuments: () => fetchDocuments(new URLSearchParams({ refresh: 'true' })),
    closeDocument: async (id) => {
      const workspace = serverWorkspace()
      const ws = workspace ? `&ws=${encodeURIComponent(workspace)}` : ''
      const response = await fetch(`${base}/api/file?id=${encodeURIComponent(id)}${ws}`, {
        method: 'DELETE',
        headers: { Authorization: `Bearer ${serverToken()}` },
      })
      if (!response.ok) throw new Error(`could not close document (${response.status})`)
      return toDocumentMeta(await readJson<ServerDocument[]>(response))
    },
    readDocument: async (id) => {
      const response = await fetch(`${base}/api/file?id=${encodeURIComponent(id)}`)
      if (!response.ok) throw new Error(`could not read document (${response.status})`)
      const body = await readJson<ServerDocument & { base_dir: string; content: string }>(response)
      return {
        id: String(body.id),
        label: body.label,
        path: body.path,
        baseDir: body.base_dir,
        content: body.content,
      }
    },
    assetUrl: (path) => `${base}/api/asset?path=${encodeURIComponent(path)}`,
    readFile: async (path) => {
      const response = await fetch(`${base}/api/read?path=${encodeURIComponent(path)}`)
      if (!response.ok) throw new Error(`could not read file (${response.status})`)
      const body = await readJson<{ content: string }>(response)
      return body.content
    },
    writeFile: async (path, content) => {
      const response = await fetch(`${base}/api/file`, {
        method: 'PUT',
        headers: {
          'Content-Type': 'application/json',
          Authorization: `Bearer ${serverToken()}`,
        },
        body: JSON.stringify({ path, content }),
      })
      if (!response.ok) throw new Error(`could not save (${response.status})`)
    },
    saveImage: async (docPath, image, name) => {
      const query = new URLSearchParams({ path: docPath, name })
      const response = await fetch(`${base}/api/image?${query}`, {
        method: 'POST',
        headers: {
          'Content-Type': image.type || 'application/octet-stream',
          Authorization: `Bearer ${serverToken()}`,
        },
        body: image,
      })
      if (!response.ok) {
        const reason = (await response.text()).trim()
        throw new Error(reason || `could not save the photo (${response.status})`)
      }
      const body = await readJson<{ relative: string }>(response)
      return body.relative
    },
    exportMarkdown: async (path, content) => {
      const response = await fetch(`${base}/api/export`, {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          Authorization: `Bearer ${serverToken()}`,
        },
        body: JSON.stringify({ path, content }),
      })
      if (!response.ok) throw new Error(`could not export (${response.status})`)
      const body = await readJson<{ path: string }>(response)
      return body.path
    },
    getLaunchFile: async () => null,
    getViewState: async () => {
      const workspace = serverWorkspace()
      if (!workspace) return null
      const response = await fetch(`${base}/api/view?ws=${encodeURIComponent(workspace)}`)
      if (!response.ok) return null
      const body = await readJson<{ doc: number | null; theme: string | null; seq: number }>(response)
      return {
        doc: body.doc === null ? null : String(body.doc),
        theme: body.theme,
        seq: body.seq,
      }
    },
    experiments: serverExperiments(base),
    tikz: serverTikz(base, serverToken),
    listThemes: async () => {
      const response = await fetch(`${base}/api/themes`)
      if (!response.ok) throw new Error(`could not list themes (${response.status})`)
      const raw = await readJson<RawPackage[]>(response)
      return checkPackages(raw, (pkg) => ({
        href: `${base}/api/themes/${encodeURIComponent(pkg.package)}/theme.css`,
      }))
    },
  }
}

/**
 * Is this page being served by `md-render --port`? The server injects a marker
 * into the `index.html` it serves, so this is known synchronously on first
 * render — no probe, and no flash of the wrong content. Anywhere else (the
 * desktop shell, `npm run dev`, tests) there is no marker and the app keeps its
 * existing desktop behaviour.
 */
export function isServerMode(): boolean {
  return (
    typeof window !== 'undefined' &&
    window.__MD_RENDER_SERVER__ === true
  )
}

/** The backend implied by the current environment. */
export function detectBackend(): Backend {
  return isServerMode() ? serverBackend() : desktopBackend()
}
