import { createContext } from 'react'

/** The document's written quiz answers, and how to save one back into it. */
export interface QuizResponses {
  /** One per `<response>`, in document order (see readQuizResponses). */
  values: string[]
  /** Absent where the document cannot be written. */
  save?: (index: number, text: string) => Promise<void>
  /**
   * Save a photo beside the document; resolves to the markdown image line
   * to put in the answer. Absent where photos cannot be saved.
   */
  addPhoto?: (file: File) => Promise<string>
  /** Turns an image link in an answer into a URL the page can load. */
  resolveImage?: (src: string) => string
}

export const QuizResponseContext = createContext<QuizResponses>({ values: [] })
