import { describe, expect, it } from 'vitest'
import { headingLines, imageLinks, imageMarkdown, insertAtSectionEnd, photoStem, preparePhoto } from '../lib/photo'
import { resolveImageSrc } from '../lib/resolveImageSrc'

const DOC = `Intro line.

# One

one body

## One.A

sub body

# Two

two body
`

const LINE = '![photo](notes.assets/p.jpg)'

describe('headingLines', () => {
  it('finds ATX and setext headings and skips fenced code', () => {
    const md = [
      '# Title',
      '```',
      '# not a heading',
      '```',
      'Setext one',
      '==========',
      '~~~~',
      '## also not',
      '~~~~',
      'Setext two',
      '---',
      '    # indented code, not a heading',
      '- list item',
      '---',
      '####### seven hashes is text',
    ].join('\n')
    expect(headingLines(md)).toEqual([
      { line: 0, level: 1 },
      { line: 4, level: 1 },
      { line: 9, level: 2 },
    ])
  })

  it('does not close a fence on a shorter or different marker', () => {
    const md = ['````', '```', '# inside', '~~~', '````', '# outside'].join('\n')
    expect(headingLines(md)).toEqual([{ line: 5, level: 1 }])
  })
})

describe('insertAtSectionEnd', () => {
  it('adds to the end of a section, before its next sibling heading', () => {
    const out = insertAtSectionEnd(DOC, 1, LINE)
    expect(out).toBe(DOC.replace('sub body\n\n# Two', `sub body\n\n${LINE}\n\n# Two`))
  })

  it('takes subsections along with their parent', () => {
    const out = insertAtSectionEnd(DOC, 0, LINE)
    // Section "One" runs through "One.A" and ends at "Two".
    expect(out.indexOf(LINE)).toBeGreaterThan(out.indexOf('sub body'))
    expect(out.indexOf(LINE)).toBeLessThan(out.indexOf('# Two'))
  })

  it('appends the last section at the end of the document', () => {
    expect(insertAtSectionEnd(DOC, 2, LINE)).toBe(`${DOC}\n${LINE}\n`)
  })

  it('puts text above the first heading into the intro', () => {
    expect(insertAtSectionEnd(DOC, -1, LINE)).toBe(DOC.replace('Intro line.\n\n', `Intro line.\n\n${LINE}\n\n`))
  })

  it('falls back to the end for no section or one that no longer exists', () => {
    expect(insertAtSectionEnd(DOC, null, LINE)).toBe(`${DOC}\n${LINE}\n`)
    expect(insertAtSectionEnd(DOC, 9, LINE)).toBe(`${DOC}\n${LINE}\n`)
    expect(insertAtSectionEnd('', null, LINE)).toBe(`${LINE}\n`)
    expect(insertAtSectionEnd('no headings', -1, LINE)).toBe(`no headings\n\n${LINE}\n`)
  })

  it('ignores heading-like lines in code when finding the section end', () => {
    const md = '# A\n\n```\n# fake\n```\n\n# B\n'
    expect(insertAtSectionEnd(md, 0, LINE)).toBe(`# A\n\n\`\`\`\n# fake\n\`\`\`\n\n${LINE}\n\n# B\n`)
  })
})

describe('image links', () => {
  it('writes a link that the renderer and resolver turn back into the file path', () => {
    const line = imageMarkdown('lecture 1 (draft).assets/photo-1.jpg')
    expect(line).toBe('![photo](lecture%201%20%28draft%29.assets/photo-1.jpg)')
    const [link] = imageLinks(line)
    expect(resolveImageSrc(link.src, '/notes', (p) => `asset:${p}`)).toBe(
      'asset:/notes/lecture 1 (draft).assets/photo-1.jpg',
    )
  })

  it('lists every image in a piece of text', () => {
    expect(imageLinks('a ![one](x.png) b\n![](y%20z.jpg)')).toEqual([
      { alt: 'one', src: 'x.png' },
      { alt: '', src: 'y%20z.jpg' },
    ])
  })
})

describe('preparePhoto', () => {
  const when = new Date(2026, 11, 29, 9, 5, 3)

  it('names photos by the time they were taken', () => {
    expect(photoStem(when)).toBe('photo-20261229-090503')
  })

  it('sends the original under its own type when it cannot be decoded here', async () => {
    // jsdom has no image decoder, so this is the path an unsupported format takes.
    const file = new File(['png bytes'], 'IMG_0001.PNG', { type: 'image/png' })
    const prepared = await preparePhoto(file, when)
    expect(prepared.name).toBe('photo-20261229-090503.png')
    expect(prepared.image).toBe(file)

    const heic = await preparePhoto(new File(['h'], 'IMG.HEIC', { type: 'image/heic' }), when)
    expect(heic.name).toBe('photo-20261229-090503.heic')
  })
})
