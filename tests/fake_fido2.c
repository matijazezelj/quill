// Stands in for libfido2 in security_keys.py, so the test needs no key and
// can't use a real one. It keeps ES256 credentials in memory and signs with
// OpenSSL. FAKE_KEYS is a file with how many keys are plugged in, creating the
// file FAKE_TOUCH touches one (the second, when choosing), and FAKE_LOG gets
// what happened. The PIN is 1234.
#include <fido.h>
#include <openssl/core_names.h>
#include <openssl/ec.h>
#include <openssl/evp.h>
#include <openssl/sha.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define ID 16
#define MAX_CREDS 32
#define MAX_LIST 64
#define MAX_FOUND 8

struct fido_dev {
    int number;
    atomic_int cancelled;
};
struct fido_dev_info {
    char path[16];
};
struct fido_cred {
    char rp[256], user[65];
    unsigned char hash[32], user_id[64], id[ID], key[64], auth_data[300];
    unsigned char exclude[MAX_LIST][ID];
    size_t user_id_len, auth_data_len;
    int resident, excluded;
};
struct found {
    unsigned char auth_data[40], sig[80], id[ID], user_id[64];
    size_t sig_len, user_id_len;
    char user[65];
};
struct fido_assert {
    char rp[256];
    unsigned char hash[32], allow[MAX_LIST][ID];
    int allowed;
    struct found found[MAX_FOUND];
    size_t count;
};

static struct {
    char rp[256], user[65];
    unsigned char id[ID], user_id[64];
    size_t user_id_len;
    int resident;
    EVP_PKEY *key;
} stored[MAX_CREDS];
static int stored_count;

static void note(const char *what, const char *detail) {
    FILE *f = fopen(getenv("FAKE_LOG"), "a");
    fprintf(f, "%s %s\n", what, detail);
    fclose(f);
}

// How the next answers are wrong, if FAKE_ANSWER names a file that says so.
static int wrong(const char *how) {
    char now[16] = "";
    FILE *f = fopen(getenv("FAKE_ANSWER"), "r");
    if (f) {
        if (fscanf(f, "%15s", now) != 1) now[0] = 0;
        fclose(f);
    }
    return !strcmp(now, how);
}

static int touched(void) { return unlink(getenv("FAKE_TOUCH")) == 0; }

static void copy_id(unsigned char *to, const unsigned char *id, size_t len) {
    memcpy(to, id, len < ID ? len : ID);
}

void fido_init(int flags) { (void)flags; }
const char *fido_strerr(int e) { (void)e; return "FAKE"; }

fido_dev_info_t *fido_dev_info_new(size_t n) { return calloc(n, sizeof(fido_dev_info_t)); }
void fido_dev_info_free(fido_dev_info_t **list, size_t n) { (void)n; free(*list); *list = NULL; }
int fido_dev_info_manifest(fido_dev_info_t *list, size_t n, size_t *found) {
    int keys = 0;
    FILE *f = fopen(getenv("FAKE_KEYS"), "r");
    if (f) {
        if (fscanf(f, "%d", &keys) != 1) keys = 0;
        fclose(f);
    }
    for (int i = 0; i < keys && i < (int)n; i++) snprintf(list[i].path, sizeof list[i].path, "k%d", i);
    *found = keys;
    return FIDO_OK;
}
const fido_dev_info_t *fido_dev_info_ptr(const fido_dev_info_t *list, size_t i) { return list + i; }
const char *fido_dev_info_path(const fido_dev_info_t *info) { return info->path; }

fido_dev_t *fido_dev_new(void) { return calloc(1, sizeof(fido_dev_t)); }
void fido_dev_free(fido_dev_t **dev) { free(*dev); *dev = NULL; }
int fido_dev_open(fido_dev_t *dev, const char *path) {
    dev->number = path[1] - '0';
    note("open", path);
    return FIDO_OK;
}
int fido_dev_close(fido_dev_t *dev) { (void)dev; note("close", "-"); return FIDO_OK; }
int fido_dev_cancel(fido_dev_t *dev) { dev->cancelled = 1; return FIDO_OK; }
int fido_dev_set_timeout(fido_dev_t *dev, int ms) { (void)dev; (void)ms; return FIDO_OK; }
bool fido_dev_is_fido2(const fido_dev_t *dev) { (void)dev; return true; }
bool fido_dev_has_pin(const fido_dev_t *dev) { (void)dev; return true; }
bool fido_dev_has_uv(const fido_dev_t *dev) { (void)dev; return false; }
int fido_dev_get_retry_count(fido_dev_t *dev, int *tries) { (void)dev; *tries = 7; return FIDO_OK; }
int fido_dev_get_touch_begin(fido_dev_t *dev) { (void)dev; return FIDO_OK; }
int fido_dev_get_touch_status(fido_dev_t *dev, int *result, int ms) {
    usleep(ms * 1000);
    *result = dev->number == 1 && touched();
    if (*result) note("chosen", "k1");
    return FIDO_OK;
}

// What both requests start with: the PIN, then a touch.
static int approve(fido_dev_t *dev, const char *pin) {
    if (pin && strcmp(pin, "1234")) {
        note("wrong", pin);
        return FIDO_ERR_PIN_INVALID;
    }
    dev->cancelled = 0;
    note("wait", pin ? "pin" : "nopin");
    for (int i = 0; i < 600; i++) {
        if (dev->cancelled) {
            note("cancelled", "-");
            return FIDO_ERR_KEEPALIVE_CANCEL;
        }
        if (touched()) return FIDO_OK;
        usleep(50000);
    }
    return FIDO_ERR_USER_ACTION_TIMEOUT;
}

static unsigned char flags(const char *pin) {
    return (wrong("untouched") ? 0 : CTAP_AUTHDATA_USER_PRESENT) |
           (pin && !wrong("unverified") ? CTAP_AUTHDATA_USER_VERIFIED : 0);
}

static void site_hash(const char *rp, unsigned char *to) {
    if (wrong("site")) rp = "evil.example";
    SHA256((const unsigned char *)rp, strlen(rp), to);
}

fido_cred_t *fido_cred_new(void) { return calloc(1, sizeof(fido_cred_t)); }
void fido_cred_free(fido_cred_t **c) { free(*c); *c = NULL; }
int fido_cred_set_type(fido_cred_t *c, int type) {
    (void)c;
    return type == COSE_ES256 ? FIDO_OK : FIDO_ERR_UNSUPPORTED_ALGORITHM;
}
int fido_cred_set_clientdata_hash(fido_cred_t *c, const unsigned char *hash, size_t n) {
    memcpy(c->hash, hash, n);
    return FIDO_OK;
}
int fido_cred_set_rp(fido_cred_t *c, const char *id, const char *name) {
    (void)name;
    snprintf(c->rp, sizeof c->rp, "%s", id);
    return FIDO_OK;
}
int fido_cred_set_user(fido_cred_t *c, const unsigned char *id, size_t n, const char *name,
                       const char *display_name, const char *icon) {
    (void)display_name;
    (void)icon;
    memcpy(c->user_id, id, n);
    c->user_id_len = n;
    snprintf(c->user, sizeof c->user, "%s", name);
    return FIDO_OK;
}
int fido_cred_set_rk(fido_cred_t *c, fido_opt_t rk) { c->resident = rk == FIDO_OPT_TRUE; return FIDO_OK; }
int fido_cred_set_uv(fido_cred_t *c, fido_opt_t uv) { (void)c; (void)uv; return FIDO_OK; }
int fido_cred_exclude(fido_cred_t *c, const unsigned char *id, size_t n) {
    copy_id(c->exclude[c->excluded++], id, n);
    return FIDO_OK;
}
int fido_dev_make_cred(fido_dev_t *dev, fido_cred_t *c, const char *pin) {
    int r = approve(dev, pin);
    if (r != FIDO_OK) return r;
    for (int i = 0; i < c->excluded; i++)
        for (int j = 0; j < stored_count; j++)
            if (!memcmp(stored[j].id, c->exclude[i], ID)) return FIDO_ERR_CREDENTIAL_EXCLUDED;
    if (stored_count == MAX_CREDS) return FIDO_ERR_KEY_STORE_FULL;

    EVP_PKEY *key = EVP_EC_gen("P-256");
    unsigned char point[65];
    size_t len;
    EVP_PKEY_get_octet_string_param(key, OSSL_PKEY_PARAM_PUB_KEY, point, sizeof point, &len);
    memcpy(c->key, point + 1, 64);
    memset(c->id, 0x5a, ID);
    c->id[0] = stored_count + 1;

    // CBOR byte string: RP ID hash, flags, counter, AAGUID, ID, COSE key.
    unsigned char *start = c->auth_data + 2, *p = start;
    site_hash(c->rp, p);
    p += 32;
    *p++ = flags(pin) | CTAP_AUTHDATA_ATT_CRED;
    memset(p, 0, 4);
    p += 4;
    memset(p, 0xab, 16);
    p += 16;
    *p++ = 0;
    *p++ = ID;
    memcpy(p, c->id, ID);
    p += ID;
    memcpy(p, "\xa5\x01\x02\x03\x26\x20\x01\x21\x58\x20", 10);
    p += 10;
    memcpy(p, point + 1, 32);
    p += 32;
    memcpy(p, "\x22\x58\x20", 3);
    p += 3;
    memcpy(p, point + 33, 32);
    p += 32;
    c->auth_data[0] = 0x58;
    c->auth_data[1] = p - start;
    c->auth_data_len = p - c->auth_data;

    memcpy(stored[stored_count].rp, c->rp, sizeof c->rp);
    memcpy(stored[stored_count].user, c->user, sizeof c->user);
    memcpy(stored[stored_count].id, c->id, ID);
    memcpy(stored[stored_count].user_id, c->user_id, sizeof c->user_id);
    stored[stored_count].user_id_len = c->user_id_len;
    stored[stored_count].resident = c->resident;
    stored[stored_count++].key = key;
    return FIDO_OK;
}
const unsigned char *fido_cred_authdata_ptr(const fido_cred_t *c) { return c->auth_data; }
size_t fido_cred_authdata_len(const fido_cred_t *c) { return c->auth_data_len; }
const unsigned char *fido_cred_id_ptr(const fido_cred_t *c) { return c->id; }
size_t fido_cred_id_len(const fido_cred_t *c) { (void)c; return ID; }
const unsigned char *fido_cred_pubkey_ptr(const fido_cred_t *c) { return c->key; }
size_t fido_cred_pubkey_len(const fido_cred_t *c) { (void)c; return 64; }

fido_assert_t *fido_assert_new(void) { return calloc(1, sizeof(fido_assert_t)); }
void fido_assert_free(fido_assert_t **a) { free(*a); *a = NULL; }
int fido_assert_set_rp(fido_assert_t *a, const char *id) {
    snprintf(a->rp, sizeof a->rp, "%s", id);
    return FIDO_OK;
}
int fido_assert_set_clientdata_hash(fido_assert_t *a, const unsigned char *hash, size_t n) {
    memcpy(a->hash, hash, n);
    return FIDO_OK;
}
int fido_assert_set_uv(fido_assert_t *a, fido_opt_t uv) { (void)a; (void)uv; return FIDO_OK; }
int fido_assert_allow_cred(fido_assert_t *a, const unsigned char *id, size_t n) {
    copy_id(a->allow[a->allowed++], id, n);
    return FIDO_OK;
}
int fido_dev_get_assert(fido_dev_t *dev, fido_assert_t *a, const char *pin) {
    int r = approve(dev, pin);
    if (r != FIDO_OK) return r;
    for (int j = 0; j < stored_count && a->count < MAX_FOUND; j++) {
        int fits = !a->allowed && stored[j].resident;
        for (int i = 0; i < a->allowed; i++) fits |= !memcmp(stored[j].id, a->allow[i], ID);
        if (!fits || strcmp(stored[j].rp, a->rp)) continue;
        struct found *f = &a->found[a->count++];
        unsigned char message[69] = {0};
        site_hash(a->rp, message);
        message[32] = flags(pin);
        message[36] = 1;
        memcpy(message + 37, a->hash, 32);
        f->auth_data[0] = 0x58;
        f->auth_data[1] = 37;
        memcpy(f->auth_data + 2, message, 37);
        EVP_MD_CTX *sign = EVP_MD_CTX_new();
        EVP_DigestSignInit(sign, NULL, EVP_sha256(), NULL, stored[j].key);
        f->sig_len = sizeof f->sig;
        EVP_DigestSign(sign, f->sig, &f->sig_len, message, sizeof message);
        EVP_MD_CTX_free(sign);
        memcpy(f->id, stored[j].id, ID);
        if (wrong("credential")) f->id[1] ^= 1;
        if (!a->allowed) {
            memcpy(f->user_id, stored[j].user_id, sizeof f->user_id);
            f->user_id_len = stored[j].user_id_len;
            memcpy(f->user, stored[j].user, sizeof f->user);
        }
    }
    return a->count ? FIDO_OK : FIDO_ERR_NO_CREDENTIALS;
}
size_t fido_assert_count(const fido_assert_t *a) { return a->count; }
const unsigned char *fido_assert_authdata_ptr(const fido_assert_t *a, size_t i) { return a->found[i].auth_data; }
size_t fido_assert_authdata_len(const fido_assert_t *a, size_t i) { (void)a; (void)i; return 39; }
const unsigned char *fido_assert_sig_ptr(const fido_assert_t *a, size_t i) { return a->found[i].sig; }
size_t fido_assert_sig_len(const fido_assert_t *a, size_t i) { return a->found[i].sig_len; }
const unsigned char *fido_assert_id_ptr(const fido_assert_t *a, size_t i) { return a->found[i].id; }
size_t fido_assert_id_len(const fido_assert_t *a, size_t i) { (void)a; (void)i; return ID; }
const unsigned char *fido_assert_user_id_ptr(const fido_assert_t *a, size_t i) { return a->found[i].user_id; }
size_t fido_assert_user_id_len(const fido_assert_t *a, size_t i) { return a->found[i].user_id_len; }
const char *fido_assert_user_name(const fido_assert_t *a, size_t i) { return a->found[i].user; }
const char *fido_assert_user_display_name(const fido_assert_t *a, size_t i) { (void)a; (void)i; return NULL; }
