// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds a JSON-array check to the external scanner so exec-form
//   instructions fall back to shell form when the rest of the line is not a valid JSON string array.
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include <wctype.h>

#include "tree_sitter/parser.h"

#define MAX_HEREDOCS 10
#define DEL_SPACE 512

typedef struct {
    bool in_heredoc;
    bool stripping_heredoc;
    unsigned heredoc_count;
    char *heredocs[MAX_HEREDOCS];
} scanner_state;

enum TokenType {
    HEREDOC_MARKER,
    HEREDOC_LINE,
    HEREDOC_END,
    HEREDOC_NL,
    ERROR_SENTINEL,
    JSON_FALLBACK,
};

void *tree_sitter_dockerfile_external_scanner_create() {
    scanner_state *state = malloc(sizeof(scanner_state));
    memset(state, 0, sizeof(scanner_state));
    return state;
}

void tree_sitter_dockerfile_external_scanner_destroy(void *payload) {
    if (!payload)
        return;

    scanner_state *state = payload;
    for (unsigned i = 0; i < MAX_HEREDOCS; i++) {
        if (state->heredocs[i]) {
            free(state->heredocs[i]);
        }
    }

    free(state);
}

unsigned tree_sitter_dockerfile_external_scanner_serialize(void *payload,
                                                           char *buffer) {
    scanner_state *state = payload;

    unsigned pos = 0;
    buffer[pos++] = state->in_heredoc;
    buffer[pos++] = state->stripping_heredoc;

    for (unsigned i = 0; i < state->heredoc_count; i++) {
        // Add the ending null byte to the length since we'll have to copy it as
        // well.
        unsigned len = strlen(state->heredocs[i]) + 1;

        // If we run out of space, just drop the heredocs that don't fit.
        // We need at least len + 1 bytes space since we'll copy len bytes below
        // and later add a null byte at the end.
        if (pos + len + 1 > TREE_SITTER_SERIALIZATION_BUFFER_SIZE) {
            break;
        }

        memcpy(&buffer[pos], state->heredocs[i], len);
        pos += len;
    }

    // Add a null byte at the end to make it easy to detect.
    buffer[pos++] = 0;
    return pos;
}

void tree_sitter_dockerfile_external_scanner_deserialize(void *payload,
                                                         const char *buffer,
                                                         unsigned length) {
    scanner_state *state = payload;
    // Free all current heredocs to avoid leaking memory when we overwrite the
    // array later.
    for (unsigned i = 0; i < state->heredoc_count; i++) {
        free(state->heredocs[i]);
        state->heredocs[i] = NULL;
    }

    if (length == 0) {
        state->in_heredoc = false;
        state->stripping_heredoc = false;
        state->heredoc_count = 0;
    } else {
        unsigned pos = 0;
        state->in_heredoc = buffer[pos++];
        state->stripping_heredoc = buffer[pos++];

        unsigned heredoc_count = 0;
        for (unsigned i = 0; i < MAX_HEREDOCS; i++) {
            unsigned len = strlen(&buffer[pos]);

            // We found the ending null byte which means that we're done.
            if (len == 0)
                break;

            // Account for the ending null byte in strings (again).
            len++;
            char *heredoc = malloc(len);
            memcpy(heredoc, &buffer[pos], len);
            state->heredocs[i] = heredoc;
            heredoc_count++;

            pos += len;
        }

        state->heredoc_count = heredoc_count;
    }
}

static void skip_whitespace(TSLexer *lexer) {
    while (lexer->lookahead != '\0' && lexer->lookahead != '\n' &&
           iswspace(lexer->lookahead))
        lexer->advance(lexer, true);
}

static bool scan_marker(scanner_state *state, TSLexer *lexer) {
    skip_whitespace(lexer);

    if (lexer->lookahead != '<')
        return false;
    lexer->advance(lexer, false);

    if (lexer->lookahead != '<')
        return false;
    lexer->advance(lexer, false);

    bool stripping = false;
    if (lexer->lookahead == '-') {
        stripping = true;
        lexer->advance(lexer, false);
    }

    int32_t quote = 0;
    if (lexer->lookahead == '"' || lexer->lookahead == '\'') {
        quote = lexer->lookahead;
        lexer->advance(lexer, false);
    }

    // Reserve a reasonable amount of space for the heredoc delimiter string.
    // Most heredocs (like EOF, EOT, EOS, FILE, etc.) are pretty short so we'll
    // usually only need a few bytes. We're also limited to less than 1024 bytes
    // by tree-sitter since our state has to fit in
    // TREE_SITTER_SERIALIZATION_BUFFER_SIZE.
    char delimiter[DEL_SPACE];

    // We start recording the actual string at position 1 since we store whether
    // it's a stripping heredoc in the first position (with either a dash or a
    // space).
    unsigned del_idx = 1;

    while (lexer->lookahead != '\0' &&
           (quote ? lexer->lookahead != quote : !iswspace(lexer->lookahead))) {
        if (lexer->lookahead == '\\') {
            lexer->advance(lexer, false);

            if (lexer->lookahead == '\0') {
                return false;
            }
        }

        if (del_idx > 0) {
            delimiter[del_idx++] = lexer->lookahead;
        }
        lexer->advance(lexer, false);

        // If we run out of space, stop recording the delimiter but keep
        // advancing the lexer to ensure that we at least parse the marker
        // correctly. Reserve two bytes: one for the strip indicator and
        // one for the terminating null byte.
        if (del_idx >= DEL_SPACE - 2) {
            del_idx = 0;
        }
    }

    if (quote) {
        if (lexer->lookahead != quote) {
            return false;
        }
        lexer->advance(lexer, false);
    }

    if (del_idx == 0) {
        lexer->result_symbol = HEREDOC_MARKER;
        return true;
    }

    delimiter[0] = stripping ? '-' : ' ';
    delimiter[del_idx] = '\0';

    // We copy the delimiter string to the heap here since we can't store our
    // stack-allocated string in our state (which is stored on the heap).
    char *del_copy = malloc(del_idx + 1);
    memcpy(del_copy, delimiter, del_idx + 1);

    if (state->heredoc_count == 0) {
        state->heredoc_count = 1;
        state->heredocs[0] = del_copy;
        state->stripping_heredoc = stripping;
    } else if (state->heredoc_count >= MAX_HEREDOCS) {
        free(del_copy);
    } else {
        state->heredocs[state->heredoc_count++] = del_copy;
    }

    lexer->result_symbol = HEREDOC_MARKER;
    return true;
}

static bool scan_content(scanner_state *state, TSLexer *lexer,
                         const bool *valid_symbols) {
    if (state->heredoc_count == 0) {
        state->in_heredoc = false;
        return false;
    }

    state->in_heredoc = true;

    if (state->stripping_heredoc) {
        skip_whitespace(lexer);
    }

    if (valid_symbols[HEREDOC_END]) {
        unsigned delim_idx = 1;
        // Look for the current heredoc delimiter.
        while (state->heredocs[0][delim_idx] != '\0' &&
               lexer->lookahead != '\0' &&
               lexer->lookahead == state->heredocs[0][delim_idx]) {
            lexer->advance(lexer, false);
            delim_idx++;
        }

        // Check if the entire string matched.
        if (state->heredocs[0][delim_idx] == '\0') {
            lexer->result_symbol = HEREDOC_END;

            // Shift the first heredoc off the list.
            free(state->heredocs[0]);

            for (unsigned i = 1; i < state->heredoc_count; i++) {
                state->heredocs[i - 1] = state->heredocs[i];
            }
            state->heredocs[state->heredoc_count - 1] = NULL;
            state->heredoc_count--;

            if (state->heredoc_count > 0) {
                state->stripping_heredoc = state->heredocs[0][0] == '-';
            } else {
                state->in_heredoc = false;
            }

            return true;
        }
    }

    if (!valid_symbols[HEREDOC_LINE])
        return false;

    lexer->result_symbol = HEREDOC_LINE;

    for (;;) {
        switch (lexer->lookahead) {
        case '\0':
            if (lexer->eof(lexer)) {
                state->in_heredoc = false;
                return true;
            }
            lexer->advance(lexer, false);
            break;

        case '\n':
            return true;

        default:
            lexer->advance(lexer, false);
        }
    }
}

// BuildKit runs json.Unmarshal on the rest of the
// instruction (continuation lines joined) and uses the shell form when it fails.
// Valid: `[` (string (, string)*)? `]` with JSON blanks around; the instruction is
// not valid when it holds anything else.
typedef struct {
    char *data;
    size_t len;
    size_t cap;
} json_buffer;

static void json_push(json_buffer *buffer, char c) {
    if (buffer->len == buffer->cap) {
        size_t cap = buffer->cap ? buffer->cap * 2 : 256;
        char *data = realloc(buffer->data, cap);
        if (!data)
            return;
        buffer->data = data;
        buffer->cap = cap;
    }
    buffer->data[buffer->len++] = c;
}

static size_t json_blanks(const json_buffer *b, size_t i) {
    while (i < b->len && (b->data[i] == ' ' || b->data[i] == '\t' ||
                          b->data[i] == '\n' || b->data[i] == '\r'))
        i++;
    return i;
}

static bool json_hex(char c) {
    return (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') ||
           (c >= 'A' && c <= 'F');
}

static bool json_string_array(const json_buffer *b) {
    size_t i = json_blanks(b, 0);
    if (i >= b->len || b->data[i] != '[')
        return false;
    i = json_blanks(b, i + 1);
    if (i < b->len && b->data[i] == ']')
        return json_blanks(b, i + 1) == b->len;
    for (;;) {
        if (i >= b->len || b->data[i] != '"')
            return false;
        i++;
        for (;;) {
            if (i >= b->len)
                return false;
            unsigned char c = (unsigned char)b->data[i];
            if (c == '"')
                break;
            if (c < 0x20)
                return false;
            if (c == '\\') {
                if (i + 1 >= b->len)
                    return false;
                char e = b->data[i + 1];
                if (e == 'u') {
                    if (i + 5 >= b->len)
                        return false;
                    for (size_t k = 2; k <= 5; k++)
                        if (!json_hex(b->data[i + k]))
                            return false;
                    i += 6;
                    continue;
                }
                if (!strchr("\"\\/bfnrt", e) || e == 0)
                    return false;
                i += 2;
                continue;
            }
            i++;
        }
        i = json_blanks(b, i + 1);
        if (i >= b->len)
            return false;
        if (b->data[i] == ']')
            return json_blanks(b, i + 1) == b->len;
        if (b->data[i] != ',')
            return false;
        i = json_blanks(b, i + 1);
    }
}

static bool scan_json_fallback(TSLexer *lexer) {
    while (lexer->lookahead == ' ' || lexer->lookahead == '\t')
        lexer->advance(lexer, true);
    if (lexer->lookahead != '[')
        return false;
    json_buffer buffer = {0};
    json_push(&buffer, '[');
    lexer->advance(lexer, false);
    // The regex takes `[` not followed by `"` or `]`.
    while (lexer->lookahead == ' ' || lexer->lookahead == '\t') {
        json_push(&buffer, (char)lexer->lookahead);
        lexer->advance(lexer, false);
    }
    if (lexer->lookahead != '"' && lexer->lookahead != ']') {
        free(buffer.data);
        return false;
    }
    // Rest of the instruction: a backslash before blanks and the end of line
    // (not itself escaped) continues it; comment and empty lines inside are skipped.
    char previous = 0;
    for (;;) {
        int32_t c = lexer->lookahead;
        if (c == 0 && lexer->eof(lexer))
            break;
        if (c == '\n')
            break;
        if (c == '\\' && previous != '\\') {
            lexer->advance(lexer, false);
            size_t blanks = 0;
            char pending[64];
            while ((lexer->lookahead == ' ' || lexer->lookahead == '\t')) {
                if (blanks < sizeof pending)
                    pending[blanks] = (char)lexer->lookahead;
                blanks++;
                lexer->advance(lexer, false);
            }
            if (lexer->lookahead == '\r')
                lexer->advance(lexer, false);
            if (lexer->lookahead == '\n') {
                lexer->advance(lexer, false);
                // Skip comment and empty lines that follow a continuation.
                for (;;) {
                    while (lexer->lookahead == ' ' || lexer->lookahead == '\t')
                        lexer->advance(lexer, false);
                    if (lexer->lookahead == '#') {
                        while (lexer->lookahead != '\n' && !lexer->eof(lexer))
                            lexer->advance(lexer, false);
                    }
                    if (lexer->lookahead == '\n' && !lexer->eof(lexer)) {
                        lexer->advance(lexer, false);
                        continue;
                    }
                    break;
                }
                previous = 0;
                continue;
            }
            json_push(&buffer, '\\');
            for (size_t k = 0; k < blanks && k < sizeof pending; k++)
                json_push(&buffer, pending[k]);
            previous = blanks ? ' ' : '\\';
            continue;
        }
        if (c != '\r')
            json_push(&buffer, (char)(c < 0x80 ? c : 'x'));
        previous = (char)c;
        lexer->advance(lexer, false);
    }
    bool valid = json_string_array(&buffer);
    free(buffer.data);
    if (valid)
        return false;
    lexer->mark_end(lexer);
    lexer->result_symbol = JSON_FALLBACK;
    return true;
}

bool tree_sitter_dockerfile_external_scanner_scan(void *payload, TSLexer *lexer,
                                                  const bool *valid_symbols) {
    scanner_state *state = payload;

    if (valid_symbols[ERROR_SENTINEL]) {
        if (state->in_heredoc) {
            return scan_content(state, lexer, valid_symbols);
        } else {
            return scan_marker(state, lexer);
        }
    }

    // HEREDOC_NL only matches a linebreak if there are open heredocs. This is
    // necessary to avoid a conflict in the grammar since a normal line break
    // could either be the start of a heredoc or the end of an instruction.
    if (valid_symbols[HEREDOC_NL]) {
        if (state->heredoc_count > 0 && lexer->lookahead == '\n') {
            lexer->result_symbol = HEREDOC_NL;
            lexer->advance(lexer, false);
            return true;
        }
    }

    if (valid_symbols[JSON_FALLBACK] && !valid_symbols[ERROR_SENTINEL]) {
        while (lexer->lookahead == ' ' || lexer->lookahead == '\t')
            lexer->advance(lexer, true);
        if (lexer->lookahead == '[')
            return scan_json_fallback(lexer);
    }

    if (valid_symbols[HEREDOC_MARKER]) {
        return scan_marker(state, lexer);
    }

    if (valid_symbols[HEREDOC_LINE] || valid_symbols[HEREDOC_END]) {
        return scan_content(state, lexer, valid_symbols);
    }

    return false;
}
