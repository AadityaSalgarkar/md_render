/**
 * Photos added from the page — a phone camera shot of a whiteboard or a
 * notebook page — are shrunk, saved beside the document by the backend, and
 * linked into the markdown.
 */

/** Longest edge kept: plenty for handwriting, a fraction of a camera original. */
const MAX_EDGE = 1600
const JPEG_QUALITY = 0.85

/** Extensions for the types a browser hands over for an un-shrunk original. */
const EXTENSION_FOR_TYPE: Record<string, string> = {
  'image/jpeg': 'jpg',
  'image/png': 'png',
  'image/gif': 'gif',
  'image/webp': 'webp',
  'image/avif': 'avif',
}

const pad = (n: number) => String(n).padStart(2, '0')

/** `photo-20261229-153204`, from local time. */
export function photoStem(now: Date = new Date()): string {
  const date = `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}`
  const time = `${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}`
  return `photo-${date}-${time}`
}

export interface PreparedPhoto {
  image: Blob
  name: string
}

/** Decode, honour EXIF rotation, and re-encode as a JPEG no larger than MAX_EDGE. */
async function shrink(file: Blob): Promise<Blob | null> {
  if (typeof createImageBitmap !== 'function' || typeof document === 'undefined') return null
  let bitmap: ImageBitmap
  try {
    bitmap = await createImageBitmap(file, { imageOrientation: 'from-image' })
  } catch {
    return null
  }
  try {
    const scale = Math.min(1, MAX_EDGE / Math.max(bitmap.width, bitmap.height))
    const canvas = document.createElement('canvas')
    canvas.width = Math.round(bitmap.width * scale)
    canvas.height = Math.round(bitmap.height * scale)
    const context = canvas.getContext('2d')
    if (!context) return null
    context.drawImage(bitmap, 0, 0, canvas.width, canvas.height)
    return await new Promise<Blob | null>((resolve) =>
      canvas.toBlob(resolve, 'image/jpeg', JPEG_QUALITY),
    )
  } finally {
    bitmap.close()
  }
}

/**
 * Get a picked or captured image ready to upload. Shrunk to a JPEG where the
 * browser can decode it; otherwise the original is sent under its own type.
 */
export async function preparePhoto(file: File, now: Date = new Date()): Promise<PreparedPhoto> {
  const stem = photoStem(now)
  const shrunk = await shrink(file)
  if (shrunk) return { image: shrunk, name: `${stem}.jpg` }
  const fromName = /\.([a-z0-9]+)$/i.exec(file.name)?.[1]?.toLowerCase()
  const extension = EXTENSION_FOR_TYPE[file.type] ?? fromName ?? 'jpg'
  return { image: file, name: `${stem}.${extension}` }
}

/** A markdown image line for a saved photo's relative link. */
export function imageMarkdown(relative: string, alt = 'photo'): string {
  const url = encodeURI(relative).replace(/\(/g, '%28').replace(/\)/g, '%29')
  return `![${alt}](${url})`
}

const FENCE = /^ {0,3}(`{3,}|~{3,})/
const ATX = /^ {0,3}(#{1,6})(?:[ \t]|$)/
const SETEXT = /^ {0,3}(=+|-+)[ \t]*$/
/** Lines that cannot be the text of a setext heading. */
const NOT_PARAGRAPH = /^ {0,3}(?:[-*+>|]|\d+[.)]|#|<|```|~~~)|^\s*$/

interface HeadingLine {
  /** Index of the heading's first line. */
  line: number
  level: number
}

/** Headings in document order, skipping anything inside fenced code. */
export function headingLines(markdown: string): HeadingLine[] {
  const lines = markdown.split('\n')
  const found: HeadingLine[] = []
  let fence: string | null = null
  lines.forEach((text, i) => {
    const opener = FENCE.exec(text)?.[1]
    if (fence) {
      if (opener && opener[0] === fence[0] && opener.length >= fence.length && text.trim() === opener) {
        fence = null
      }
      return
    }
    if (opener) {
      fence = opener
      return
    }
    const atx = ATX.exec(text)
    if (atx) {
      found.push({ line: i, level: atx[1].length })
      return
    }
    const setext = SETEXT.exec(text)
    const previous = i > 0 ? lines[i - 1] : ''
    const previousIsHeading = found.length > 0 && found[found.length - 1].line === i - 1
    if (setext && i > 0 && !NOT_PARAGRAPH.test(previous) && !previousIsHeading) {
      found.push({ line: i - 1, level: setext[1][0] === '=' ? 1 : 2 })
    }
  })
  return found
}

/**
 * Insert `snippet` as its own paragraph at the end of a section.
 * `heading` is the section's position among all headings (as rendered, in
 * order); `-1` means the text before the first heading; `null`, or a
 * position past the last heading, means the end of the document.
 * A section ends where the next heading of the same or a higher level starts.
 */
export function insertAtSectionEnd(markdown: string, heading: number | null, snippet: string): string {
  const lines = markdown.split('\n')
  const headings = headingLines(markdown)
  let at = lines.length
  if (heading !== null && heading < 0) {
    at = headings[0]?.line ?? lines.length
  } else if (heading !== null && heading < headings.length) {
    const own = headings[heading]
    const next = headings.slice(heading + 1).find((h) => h.level <= own.level)
    if (next) at = next.line
  }

  const before = lines.slice(0, at)
  while (before.length > 0 && before[before.length - 1].trim() === '') before.pop()
  const after = lines.slice(at)
  const head = before.length > 0 ? [...before, ''] : []
  const tail = after.length > 0 ? ['', ...after] : ['']
  return [...head, snippet, ...tail].join('\n')
}

/** Every rendered heading, in document order — the ones sectionInView counts. */
const ALL_HEADINGS = 'h1, h2, h3, h4, h5, h6'

/**
 * Position, among all rendered headings, of the last one scrolled above the
 * top third of the pane — the section being read, numbered the way
 * insertAtSectionEnd counts. -1 when the reader is above the first heading.
 * Headings inside collapsed sections still count (they are in the markdown)
 * but are never the one in view.
 */
export function sectionInView(scroller: HTMLElement, article: HTMLElement): number {
  const line = scroller.getBoundingClientRect().top + scroller.clientHeight * 0.3
  let found = -1
  article.querySelectorAll<HTMLElement>(ALL_HEADINGS).forEach((heading, i) => {
    if (heading.getClientRects().length === 0) return
    if (heading.getBoundingClientRect().top <= line) found = i
  })
  return found
}

/** Image links (`![alt](src)`) in a piece of markdown, in order. */
export function imageLinks(markdown: string): Array<{ alt: string; src: string }> {
  return Array.from(markdown.matchAll(/!\[([^\]]*)\]\(\s*<?([^)\s>]+)>?\s*\)/g), (m) => ({
    alt: m[1],
    src: m[2],
  }))
}
