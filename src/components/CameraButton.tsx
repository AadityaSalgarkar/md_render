import { useEffect, useRef, useState, type ReactNode } from 'react'

interface CameraButtonProps {
  /**
   * Called with the captured or picked image; the button is busy until it
   * settles, then briefly shows whether it worked (a rejection = failed).
   */
  onPhoto: (file: File) => Promise<void>
  label: string
  className?: string
  disabled?: boolean
  children?: ReactNode
}

/**
 * A button that opens the camera on a phone (`capture="environment"`, the
 * rear camera) and a file picker elsewhere. Needs no camera permission or
 * HTTPS: the browser hands over a photo the way it would a picked file.
 */
export function CameraButton({ onPhoto, label, className, disabled, children }: CameraButtonProps) {
  const inputRef = useRef<HTMLInputElement>(null)
  const [busy, setBusy] = useState(false)
  // Shown on the button itself, which may be the only thing on screen (a phone).
  const [outcome, setOutcome] = useState<'done' | 'failed' | null>(null)
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null)
  useEffect(() => () => {
    if (timer.current) clearTimeout(timer.current)
  }, [])

  const settle = (result: 'done' | 'failed') => {
    setOutcome(result)
    if (timer.current) clearTimeout(timer.current)
    timer.current = setTimeout(() => setOutcome(null), result === 'failed' ? 4000 : 1500)
  }

  const state = busy ? 'is-busy' : outcome === 'done' ? 'is-done' : outcome === 'failed' ? 'is-failed' : ''
  const title = outcome === 'failed' ? `${label} — that photo could not be saved` : label

  return (
    <>
      <button
        type="button"
        className={`${className ?? ''} ${state}`.trim()}
        aria-label={label}
        title={title}
        aria-busy={busy}
        disabled={disabled || busy}
        onClick={() => inputRef.current?.click()}
      >
        {children ?? <CameraIcon />}
      </button>
      <input
        ref={inputRef}
        type="file"
        accept="image/*"
        capture="environment"
        hidden
        data-testid="camera-input"
        onChange={async (event) => {
          const input = event.currentTarget
          const file = input.files?.[0]
          // Cleared so taking the same photo twice still fires a change.
          input.value = ''
          if (!file) return
          setBusy(true)
          try {
            await onPhoto(file)
            settle('done')
          } catch (err) {
            console.error('md-render: could not add the photo', err)
            settle('failed')
          } finally {
            setBusy(false)
          }
        }}
      />
    </>
  )
}

export function CameraIcon() {
  return (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M23 19a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4l2-3h6l2 3h4a2 2 0 0 1 2 2z" />
      <circle cx="12" cy="13" r="4" />
    </svg>
  )
}
