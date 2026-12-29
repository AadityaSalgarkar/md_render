import { describe, expect, it } from 'vitest'
import { render } from '@testing-library/react'
import { Preview } from '../components/Preview'
import { imageMarkdown } from '../lib/photo'

const assetUrl = (path: string) => `/api/asset?path=${encodeURIComponent(path)}`

function rendered(content: string): Array<string | null> {
  const { container } = render(
    <Preview content={content} tocOpen={false} baseDir="/docs" assetUrl={assetUrl} />,
  )
  return Array.from(container.querySelectorAll('article img'), (img) => img.getAttribute('src'))
}

describe('rendered images with spaces in their path', () => {
  it('load the file an angle-bracket link names', () => {
    expect(rendered('![b](<my notes.assets/board 2.jpg>)')).toEqual([
      assetUrl('/docs/my notes.assets/board 2.jpg'),
    ])
  })

  it('load the file a photo link written by the app names', () => {
    expect(rendered(imageMarkdown('lecture 1 (draft).assets/photo-1.jpg'))).toEqual([
      assetUrl('/docs/lecture 1 (draft).assets/photo-1.jpg'),
    ])
  })
})
