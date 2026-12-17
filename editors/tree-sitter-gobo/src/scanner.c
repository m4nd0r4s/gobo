// External scanner of the Gobo grammar. See the header of grammar.js for why it exists; the
// look-aheads below mirror crates/gobo-syntax/src/parser.rs.
//
// The lexer cannot rewind, so every path decides with a single forward pass: `mark_end` fixes the
// end of the token (zero-width for the "same line" guards, the word for the contextual keywords)
// and anything read after it is look-ahead only.

#include "tree_sitter/parser.h"

#include <stdbool.h>
#include <string.h>

enum TokenType {
  STMT_END,
  SL_BRACE,
  RET_VALUE,
  KW_ECS,
  KW_BEHAVIOUR,
  KW_CORO,
  KW_SYSTEM,
  KW_TEST,
  KW_ON,
  KW_MODULE,
  KW_CONCURRENT,
  KW_WAIT_UNTIL,
  KW_QUERY,
  KW_ACCESS,
  KW_MEMBER,
  ERROR_SENTINEL,
};

void *tree_sitter_gobo_external_scanner_create(void) { return NULL; }
void tree_sitter_gobo_external_scanner_destroy(void *p) { (void)p; }
unsigned tree_sitter_gobo_external_scanner_serialize(void *p, char *b) {
  (void)p;
  (void)b;
  return 0;
}
void tree_sitter_gobo_external_scanner_deserialize(void *p, const char *b, unsigned n) {
  (void)p;
  (void)b;
  (void)n;
}

static inline void adv(TSLexer *l) { l->advance(l, false); }
static inline void skip(TSLexer *l) { l->advance(l, true); }

static inline bool is_ident_start(int32_t c) {
  return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || c == '_';
}
static inline bool is_ident_char(int32_t c) { return is_ident_start(c) || (c >= '0' && c <= '9'); }
static inline bool is_hspace(int32_t c) { return c == ' ' || c == '\t' || c == '\r'; }
static inline bool is_space(int32_t c) { return is_hspace(c) || c == '\n'; }

// look-ahead helpers (they consume, but only after mark_end)
static void look_hspace(TSLexer *l) {
  while (is_hspace(l->lookahead)) adv(l);
}
static void look_space(TSLexer *l) {
  while (is_space(l->lookahead)) adv(l);
}

// Read an identifier into buf (NUL-terminated, truncated); returns its length (0 if none).
static size_t read_ident(TSLexer *l, char *buf, size_t cap) {
  size_t n = 0;
  if (!is_ident_start(l->lookahead)) {
    buf[0] = 0;
    return 0;
  }
  while (is_ident_char(l->lookahead)) {
    if (n + 1 < cap) buf[n] = (char)l->lookahead;
    n++;
    adv(l);
  }
  buf[n < cap ? n : cap - 1] = 0;
  return n;
}

// At `<`: `<Ident >` or `<mut Ident >`  (the shape of `res<R>()` and `e.get<C>()`)
static bool access_tail(TSLexer *l) {
  char b[16];
  if (l->lookahead != '<') return false;
  adv(l);
  look_space(l);
  size_t n = read_ident(l, b, sizeof b);
  if (n == 0) return false;
  look_space(l);
  if (n == 3 && strcmp(b, "mut") == 0 && is_ident_start(l->lookahead)) {
    read_ident(l, b, sizeof b);
    look_space(l);
  }
  return l->lookahead == '>';
}

// At `<`: `<Ident` then `,` `>` `<` or another identifier  (the shape of `query<A, B>`)
static bool query_tail(TSLexer *l) {
  char b[16];
  if (l->lookahead != '<') return false;
  adv(l);
  look_space(l);
  if (read_ident(l, b, sizeof b) == 0) return false;
  look_space(l);
  int32_t c = l->lookahead;
  return c == ',' || c == '>' || c == '<' || is_ident_start(c);
}

bool tree_sitter_gobo_external_scanner_scan(void *payload, TSLexer *l, const bool *valid) {
  (void)payload;
  if (valid[ERROR_SENTINEL]) return false;

  while (is_hspace(l->lookahead)) skip(l);
  int32_t c = l->lookahead;

  // `return` followed by a value on the same line
  if (valid[RET_VALUE]) {
    bool has = !(c == 0 || c == '\n' || c == '}' || c == ')' || c == ']' || c == ',' || c == ';');
    l->mark_end(l);
    if (has && c == '/') {
      adv(l);
      has = l->lookahead != '/';  // `//` is a comment
    }
    if (has) {
      l->result_symbol = RET_VALUE;
      return true;
    }
    if (c == '/') return false;
  }

  bool want_word = valid[STMT_END] || valid[KW_ECS] || valid[KW_BEHAVIOUR] || valid[KW_CORO] ||
                   valid[KW_SYSTEM] || valid[KW_TEST] || valid[KW_ON] || valid[KW_MODULE] ||
                   valid[KW_CONCURRENT] || valid[KW_WAIT_UNTIL] || valid[KW_QUERY] ||
                   valid[KW_ACCESS] || valid[KW_MEMBER];
  if (!want_word && !valid[SL_BRACE]) return false;

  // Zero-width tokens end here, before any further whitespace; keywords start after it.
  l->mark_end(l);

  bool crossed_newline = false;
  while (is_space(l->lookahead)) {
    if (l->lookahead == '\n') crossed_newline = true;
    skip(l);
  }
  c = l->lookahead;

  // `Name {`: the brace of a struct literal must be on the line of the name
  if (c == '{') {
    if (valid[SL_BRACE] && !crossed_newline) {
      l->result_symbol = SL_BRACE;
      return true;
    }
    return false;
  }

  // after a newline, a character that could continue the expression ends the statement
  if (valid[STMT_END] && crossed_newline) {
    bool starts = false;
    switch (c) {
      case '(':
      case '[':
      case '?':
      case '+':
      case '-':
      case '*':
      case '%':
      case '<':
      case '>':
        starts = true;
        break;
      case '/':
      case '=':
      case '!':
      case '.': {
        adv(l);
        int32_t d = l->lookahead;
        starts = (c == '/' && d != '/') ||  // `//` is a comment
                 (c == '=' && d != '>') ||
                 (c == '!' && d == '=') ||
                 (c == '.' && d != '.');  // `..` and `..=` are ranges
        break;
      }
      default:
        break;
    }
    if (starts) {
      l->result_symbol = STMT_END;
      return true;
    }
  }
  if (!is_ident_start(c)) return false;

  char w[16];
  size_t n = read_ident(l, w, sizeof w);

  if (valid[STMT_END] && crossed_newline && (c == 'a' || c == 'o') &&
      ((n == 2 && (strcmp(w, "as") == 0 || strcmp(w, "or") == 0)) ||
       (n == 3 && strcmp(w, "and") == 0))) {
    l->result_symbol = STMT_END;
    return true;  // the token ends at the mark made before the whitespace
  }

  if (n == 0 || n >= sizeof w) return false;
  l->mark_end(l);  // the token is the word itself

  if (valid[KW_BEHAVIOUR] && strcmp(w, "behaviour") == 0) {
    look_space(l);
    if (is_ident_start(l->lookahead)) {
      l->result_symbol = KW_BEHAVIOUR;
      return true;
    }
    return false;
  }
  if (valid[KW_ECS] && (strcmp(w, "component") == 0 || strcmp(w, "event") == 0 ||
                        strcmp(w, "message") == 0 || strcmp(w, "resource") == 0)) {
    char b[4];
    look_space(l);
    if (read_ident(l, b, sizeof b) == 0) return false;
    look_space(l);
    if (l->lookahead == '{') {
      l->result_symbol = KW_ECS;
      return true;
    }
    return false;
  }
  if (valid[KW_CORO] && strcmp(w, "coro") == 0) {
    char b[4];
    look_hspace(l);
    size_t m = read_ident(l, b, sizeof b);
    if (m == 2 && strcmp(b, "fn") == 0) {
      l->result_symbol = KW_CORO;
      return true;
    }
    if (m == 0) return false;
    look_space(l);
    if (l->lookahead == '(' || l->lookahead == '<') {
      l->result_symbol = KW_CORO;
      return true;
    }
    return false;
  }
  if (valid[KW_SYSTEM] && strcmp(w, "system") == 0) {
    char b[4];
    look_space(l);
    if (read_ident(l, b, sizeof b) == 0) return false;
    look_space(l);
    if (l->lookahead == '(') {
      l->result_symbol = KW_SYSTEM;
      return true;
    }
    return false;
  }
  if (valid[KW_TEST] && strcmp(w, "test") == 0) {
    look_space(l);
    if (l->lookahead == '"') {
      l->result_symbol = KW_TEST;
      return true;
    }
    return false;
  }
  if (valid[KW_ON] && strcmp(w, "on") == 0) {
    look_space(l);
    if (is_ident_start(l->lookahead)) {
      l->result_symbol = KW_ON;
      return true;
    }
    return false;
  }
  if (valid[KW_MODULE] && strcmp(w, "module") == 0) {
    look_hspace(l);
    if (is_ident_start(l->lookahead)) {
      l->result_symbol = KW_MODULE;
      return true;
    }
    return false;
  }
  if (valid[KW_CONCURRENT] && (strcmp(w, "race") == 0 || strcmp(w, "all") == 0)) {
    look_hspace(l);
    if (l->lookahead == '{') {
      l->result_symbol = KW_CONCURRENT;
      return true;
    }
    return false;
  }
  if (valid[KW_WAIT_UNTIL] && strcmp(w, "wait_until") == 0) {
    look_hspace(l);
    if (l->lookahead == '{') {
      l->result_symbol = KW_WAIT_UNTIL;
      return true;
    }
    return false;
  }
  if (valid[KW_QUERY] && (strcmp(w, "query") == 0 || strcmp(w, "removed") == 0)) {
    look_space(l);
    if (query_tail(l)) {
      l->result_symbol = KW_QUERY;
      return true;
    }
    return false;
  }
  if (valid[KW_ACCESS] && (strcmp(w, "res") == 0 || strcmp(w, "despawn_all") == 0 ||
                           strcmp(w, "has_res") == 0 || strcmp(w, "remove_res") == 0)) {
    look_space(l);
    if (access_tail(l)) {
      l->result_symbol = KW_ACCESS;
      return true;
    }
    return false;
  }
  if (valid[KW_MEMBER] &&
      (strcmp(w, "get") == 0 || strcmp(w, "has") == 0 || strcmp(w, "remove") == 0)) {
    look_hspace(l);
    if (access_tail(l)) {
      l->result_symbol = KW_MEMBER;
      return true;
    }
    return false;
  }
  return false;
}
