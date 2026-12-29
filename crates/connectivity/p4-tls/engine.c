/* BearSSL contexts cannot move while a handshake is in progress. */
#include <bearssl.h>
#include <string.h>
#include "roots.h"

typedef struct {
    br_ssl_client_context client;
    br_x509_minimal_context x509;
    unsigned char io[BR_SSL_BUFSIZE_BIDI];
#ifndef P4_BARE
    br_x509_decoder_context decoder;
    br_x509_trust_anchor local;
    unsigned char dn[512];
#endif
} engine;

_Static_assert(sizeof(engine) <= 49152, "increase the Rust TLS reservation");
_Static_assert(_Alignof(engine) <= 16, "TLS reservation alignment");
_Static_assert(TAs_NUM > 0, "missing root certificates");

#ifdef P4_BARE
/* Rust's compiler-builtins provides the other memory operations. */
size_t strlen(const char *s) {
    size_t len = 0;
    while (s[len]) len++;
    return len;
}
#else
/* Only used by loopback tests with temporary trust anchors. */
static void append_dn(void *ctx, const void *buf, size_t len) {
    engine *state = ctx;
    size_t n = state->local.dn.len;
    if (n > sizeof state->dn || len > sizeof state->dn - n) {
        state->local.dn.len = sizeof state->dn + 1;
        return;
    }
    memcpy(state->dn + n, buf, len);
    state->local.dn.len += len;
}
#endif

br_ssl_engine_context *p4_tls_begin(engine *state, const char *name,
    uint64_t unix_seconds, const unsigned char *seed,
    const unsigned char *test_ca, size_t test_ca_len) {
    static const uint16_t suites[] = {
        BR_TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256,
        BR_TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256,
        BR_TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256,
        BR_TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256,
        BR_TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384,
        BR_TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384
    };
    const br_x509_trust_anchor *roots = TAs;
    size_t count = TAs_NUM;
    memset(state, 0, sizeof *state);
#ifndef P4_BARE
    if (test_ca_len) {
        br_x509_decoder_init(&state->decoder, append_dn, state);
        br_x509_decoder_push(&state->decoder, test_ca, test_ca_len);
        br_x509_pkey *key = br_x509_decoder_get_pkey(&state->decoder);
        if (!key || state->local.dn.len > sizeof state->dn) return NULL;
        state->local.dn.data = state->dn;
        state->local.flags = BR_X509_TA_CA;
        state->local.pkey = *key;
        roots = &state->local;
        count = 1;
    }
#endif
    br_ssl_client_init_full(&state->client, &state->x509, roots, count);
    br_x509_minimal_set_time(&state->x509, 719528 + unix_seconds / 86400, unix_seconds % 86400);
    br_ssl_engine_context *e = &state->client.eng;
    br_ssl_engine_set_versions(e, BR_TLS12, BR_TLS12);
    br_ssl_engine_add_flags(e, BR_OPT_NO_RENEGOTIATION);
    br_ssl_engine_set_suites(e, suites, sizeof suites / sizeof suites[0]);
    br_ssl_engine_set_buffer(e, state->io, sizeof state->io, 1);
    br_ssl_engine_inject_entropy(e, seed, 32);
    if (!br_ssl_client_reset(&state->client, name, 0)) return NULL;
    return e;
}

int p4_tls_error(const br_ssl_engine_context *e) {
    return br_ssl_engine_last_error(e);
}
