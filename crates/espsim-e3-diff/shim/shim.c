/* Shim around the vendored eversense.c: one E3 model plus a fake radio, so
 * the Rust differential test can drive the C reference and compare every
 * notification byte-for-byte.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 * TEST EQUIPMENT ONLY. */
#include <stdio.h>
#include <string.h>

#include "eversense.h"
#include "shim.h"
#include "shim_int.h"

ev_t g_ev;
int64_t g_now;
uint8_t g_sent[SHIM_MAX_SENT][EV_MTU_MAX];
size_t g_sent_n[SHIM_MAX_SENT];
int g_n_sent;
bool g_advertising;
char g_adv_name[16];
int g_disconnects;
int g_saves;
uint64_t g_rng;

/* xorshift64*, identical to the Rust core's Rng (eversense/mod.rs). */
uint64_t shim_next_u64(void)
{
    uint64_t x = g_rng;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    g_rng = x;
    return x * 0x2545F4914F6CDD1DULL;
}

/* The one symbol eversense.c takes from the DASH stack: the same stream as
 * the Rust core, low byte of each draw (Rng::fill). */
void dash_random(uint8_t *p, size_t n)
{
    for (size_t i = 0; i < n; i++) {
        p[i] = (uint8_t)shim_next_u64();
    }
}

static void s_send(void *ctx, const uint8_t *p, size_t n)
{
    (void)ctx;
    if (g_n_sent < SHIM_MAX_SENT) {
        memcpy(g_sent[g_n_sent], p, n);
        g_sent_n[g_n_sent] = n;
        g_n_sent++;
    }
}

/* The harness's fake radio: the disconnect callback drops the link. */
static void s_disconnect(void *ctx)
{
    (void)ctx;
    g_disconnects++;
    ev_on_disconnect(&g_ev);
}

static void s_advertise(void *ctx, bool on, const char *name, const uint8_t addr[6])
{
    (void)ctx;
    (void)addr;
    g_advertising = on;
    snprintf(g_adv_name, sizeof g_adv_name, "%s", name);
}

static int64_t s_now(void *ctx)
{
    (void)ctx;
    return g_now;
}

static void s_save(void *ctx, const ev_state_t *st)
{
    (void)ctx;
    (void)st;
    g_saves++;
}

static const ev_io_t g_io = {
    .send = s_send,
    .disconnect = s_disconnect,
    .advertise = s_advertise,
    .now = s_now,
    .save = s_save,
};

void shim_e3_new(uint64_t seed, int64_t now)
{
    g_rng = seed != 0 ? seed : 0x9e3779b97f4a7c15ULL;

    /* Identity in the order the Rust core derives it (Rng then fresh): one
     * draw for the serial number, then sensor_id, then addr. ev_state_fresh
     * draws addr and sensor_id in its own order, so overwrite them after and
     * keep the stream where the Rust Rng would be. */
    uint64_t n = shim_next_u64() % 1000000;
    char serial[8];
    snprintf(serial, sizeof serial, "9%06u", (unsigned)n);
    uint8_t sensor_id[EV_SENSOR_ID_LEN];
    uint8_t addr[6];
    for (size_t i = 0; i < EV_SENSOR_ID_LEN; i++) {
        sensor_id[i] = (uint8_t)shim_next_u64();
    }
    for (size_t i = 0; i < sizeof addr; i++) {
        addr[i] = (uint8_t)shim_next_u64();
    }
    addr[5] |= 0xc0; /* NimBLE random-static address type */
    uint64_t after_fresh = g_rng;

    ev_state_t st;
    ev_state_fresh(&st, EV_MODEL_E3, serial, now);
    memcpy(st.sensor_id, sensor_id, sizeof sensor_id);
    memcpy(st.addr, addr, sizeof addr);
    g_rng = after_fresh;

    ev_init(&g_ev, &st, &g_io, true);

    g_now = now;
    g_n_sent = 0;
    g_advertising = false;
    g_adv_name[0] = '\0';
    g_disconnects = 0;
    g_saves = 0;
}

void shim_destroy(void)
{
    g_n_sent = 0;
}

void shim_set_now(int64_t now)
{
    g_now = now;
}

void shim_connect(void)
{
    ev_on_connect(&g_ev);
    /* A connected phone ends the advertising set; ev_on_connect does not
     * call io->advertise, the harness's fake radio fakes it here. */
    g_advertising = false;
}

void shim_disconnect(void)
{
    ev_on_disconnect(&g_ev);
}

void shim_set_mtu(uint16_t mtu)
{
    ev_on_mtu(&g_ev, mtu);
}

void shim_subscribe(bool on)
{
    ev_on_subscribe(&g_ev, on);
}

void shim_tick(void)
{
    ev_tick(&g_ev);
}

void shim_service(void)
{
    ev_service(&g_ev);
}

void shim_write(const uint8_t *p, size_t n)
{
    ev_on_write(&g_ev, p, n);
}

void shim_add_reading(uint16_t glucose)
{
    ev_add_reading(&g_ev, glucose);
}

void shim_set_battery(uint8_t percent)
{
    ev_set_battery(&g_ev, percent);
}

void shim_set_signal_loss(bool lost)
{
    ev_set_signal_loss(&g_ev, lost);
}

void shim_set_alarm(uint8_t code)
{
    ev_set_alarm(&g_ev, code);
}

int shim_n_sent(void)
{
    return g_n_sent;
}

size_t shim_sent_len(int i)
{
    return i >= 0 && i < g_n_sent ? g_sent_n[i] : 0;
}

size_t shim_sent_copy(int i, uint8_t *out, size_t cap)
{
    if (i < 0 || i >= g_n_sent) {
        return 0;
    }
    size_t n = g_sent_n[i] < cap ? g_sent_n[i] : cap;
    memcpy(out, g_sent[i], n);
    return n;
}

bool shim_advertising(void)
{
    return g_advertising;
}

void shim_adv_name(char out[16])
{
    snprintf(out, 16, "%s", g_adv_name);
}

int shim_disconnects(void)
{
    return g_disconnects;
}

int shim_saves(void)
{
    return g_saves;
}