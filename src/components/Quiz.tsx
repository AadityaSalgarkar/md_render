import { Children, createContext, isValidElement, useContext, useState } from 'react'
import { QuizResponseContext } from './quizResponseContext'
import { CameraButton, CameraIcon } from './CameraButton'
import { imageLinks } from '../lib/photo'

/**
 * Renderers for the <quiz> authoring tag (rewritten to md-quiz / md-enumerate /
 * md-option / md-response by src/lib/quiz.ts before parsing). The question is
 * always visible; the options stay out of the DOM until the eye button reveals
 * them; a <response> is a box the reader writes an answer in.
 */

interface QuizState {
  revealed: boolean
  reveal: () => void
}

const QuizContext = createContext<QuizState | null>(null)

type TagProps = { children?: React.ReactNode; node?: unknown }

export function Quiz({ children, node }: TagProps) {
  void node
  const [revealed, setRevealed] = useState(false)

  return (
    <QuizContext.Provider value={{ revealed, reveal: () => setRevealed(true) }}>
      <div className="quiz-card">
        <div className="quiz-header">
          <span className="quiz-kicker">Quiz</span>
          <button
            type="button"
            className="quiz-eye"
            aria-expanded={revealed}
            aria-label={revealed ? 'Hide options' : 'Reveal options'}
            title={revealed ? 'Hide options' : 'Reveal options'}
            onClick={() => setRevealed((prev) => !prev)}
          >
            {revealed ? <EyeOffIcon /> : <EyeIcon />}
          </button>
        </div>
        <div className="quiz-body">{children}</div>
      </div>
    </QuizContext.Provider>
  )
}

export function Enumerate({ children, node }: TagProps) {
  void node
  const quiz = useContext(QuizContext)

  // Outside a quiz there is nothing to hide — render the options plainly.
  if (!quiz) return <ol className="quiz-options">{children}</ol>

  if (!quiz.revealed) {
    const count = countOptions(children)
    return (
      <button type="button" className="quiz-hidden-row" onClick={quiz.reveal}>
        {count > 0 ? `${count} option${count === 1 ? '' : 's'} hidden` : 'options hidden'}
      </button>
    )
  }

  return <ol className="quiz-options">{children}</ol>
}

export function Option({ children, node }: TagProps) {
  void node
  return <li className="quiz-option">{children}</li>
}

/**
 * <answer> — hidden until explicitly opened, independently of the quiz's
 * option reveal. Works inside a quiz card or standalone in any document.
 */
export function Answer({ children, node }: TagProps) {
  void node
  const [open, setOpen] = useState(false)

  if (!open) {
    return (
      <button
        type="button"
        className="answer-toggle"
        aria-expanded={false}
        onClick={() => setOpen(true)}
      >
        Show answer
      </button>
    )
  }

  return (
    <div className="answer-card">
      <div className="answer-head">
        <button
          type="button"
          className="answer-label"
          aria-expanded={true}
          onClick={() => setOpen(false)}
        >
          Answer
        </button>
        <button
          type="button"
          className="answer-close"
          aria-label="Hide answer"
          title="Hide answer"
          onClick={() => setOpen(false)}
        >
          ×
        </button>
      </div>
      <div className="answer-body">{children}</div>
    </div>
  )
}

type SaveStatus = 'idle' | 'saving' | 'saved' | 'error' | 'photo-saved' | 'photo-error'

const STATUS_TEXT: Record<SaveStatus, string> = {
  idle: '',
  saving: '',
  saved: 'Saved to the document',
  error: 'Could not save the answer',
  'photo-saved': 'Photo added to the answer',
  'photo-error': 'Could not save the photo',
}

/**
 * <response> — a box for the reader's own answer. Saving writes the text into
 * the `<response>` tag in the markdown file, where the author (or a tutoring
 * agent) can read it back. A photo (the camera on a phone) is saved beside the
 * document and its image link added to the answer straight away.
 */
export function QuizResponse({ node, 'data-index': rawIndex }: TagProps & { 'data-index'?: string }) {
  void node
  const responses = useContext(QuizResponseContext)
  const index = Number(rawIndex)
  const stored = responses.values[index] ?? ''
  const [draft, setDraft] = useState(stored)
  const [status, setStatus] = useState<SaveStatus>('idle')

  // Follow the file when it changes underneath a box the reader has not touched
  // (an agent wrote the answer, or the file was edited elsewhere).
  const [shown, setShown] = useState(stored)
  if (stored !== shown) {
    setShown(stored)
    if (draft === shown) setDraft(stored)
  }

  const save = responses.save
  const dirty = draft.trim() !== stored
  const submit = async () => {
    if (!save || !dirty) return
    setStatus('saving')
    try {
      await save(index, draft)
      setStatus('saved')
    } catch (err) {
      console.error('md-render: could not save the quiz answer', err)
      setStatus('error')
    }
  }

  const addPhoto = responses.addPhoto
  const attachPhoto = async (file: File) => {
    if (!save || !addPhoto) return
    setStatus('saving')
    try {
      const line = await addPhoto(file)
      const next = [draft.trim(), line].filter(Boolean).join('\n')
      await save(index, next)
      setDraft(next)
      setStatus('photo-saved')
    } catch (err) {
      console.error('md-render: could not add the photo', err)
      setStatus('photo-error')
    }
  }

  const photos = imageLinks(draft)
  const resolveImage = responses.resolveImage ?? ((src: string) => src)

  return (
    <div className="quiz-response">
      <textarea
        className="quiz-response-input"
        aria-label="Your answer"
        placeholder="Write your answer…"
        rows={3}
        value={draft}
        onChange={(event) => {
          setDraft(event.target.value)
          setStatus('idle')
        }}
        onKeyDown={(event) => {
          if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
            event.preventDefault()
            void submit()
          }
        }}
      />
      {photos.length > 0 && (
        <div className="quiz-response-photos">
          {photos.map((photo, i) => (
            <a key={`${i}:${photo.src}`} href={resolveImage(photo.src)} target="_blank" rel="noreferrer">
              <img src={resolveImage(photo.src)} alt={photo.alt || 'photo'} loading="lazy" />
            </a>
          ))}
        </div>
      )}
      <div className="quiz-response-foot">
        <span className="quiz-response-status" role="status">
          {!save ? 'Answers cannot be saved here' : STATUS_TEXT[status]}
        </span>
        {save && addPhoto && (
          <CameraButton
            className="quiz-response-photo"
            label="Add a photo to the answer"
            disabled={status === 'saving'}
            onPhoto={attachPhoto}
          >
            <CameraIcon />
            <span>Add photo</span>
          </CameraButton>
        )}
        {save && (
          <button
            type="button"
            className="quiz-response-save"
            disabled={!dirty || status === 'saving'}
            onClick={() => void submit()}
          >
            {status === 'saving' ? 'Saving…' : 'Save answer'}
          </button>
        )}
      </div>
    </div>
  )
}

/** Count md-option children, ignoring whitespace text between tags. */
function countOptions(children: React.ReactNode): number {
  return Children.toArray(children).filter(
    (child) => isValidElement(child) && child.type === Option,
  ).length
}

/* Same eye the app uses for its Read control. */
function EyeIcon() {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z" />
      <circle cx="12" cy="12" r="3" />
    </svg>
  )
}

function EyeOffIcon() {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94" />
      <path d="M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8a18.5 18.5 0 0 1-2.16 3.19" />
      <path d="M14.12 14.12a3 3 0 1 1-4.24-4.24" />
      <line x1="1" y1="1" x2="23" y2="23" />
    </svg>
  )
}
