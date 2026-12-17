; Doc comments are Markdown (the three slashes are skipped)
((doc_comment) @injection.content
  (#set! injection.language "markdown_inline")
  (#offset! @injection.content 0 3 0 0))

; TODO / FIXME / NOTE markers
((comment) @injection.content
  (#set! injection.language "comment"))
