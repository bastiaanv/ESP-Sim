/* Host tests for the simulated Eversense 365 (components/cgmsim/src/eversense.c).
 *
 * The client side mirrors EversenseKit: EncodingOperations.encode/split for the writes,
 * PacketFraming.appendReceivedChunk for the notifications, and the packets' parse offsets.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later */
#include <stdbool.h>
#include <stdlib.h>

#include "cgm.h"
#include "eversense.h"
#include "test.h"

#define MAX_SENT 600

static struct {
    int64_t now;
    uint8_t sent[MAX_SENT][EV_MTU_MAX];
    size_t sent_n[MAX_SENT];
    int n_sent;
    bool advertising;
    char adv_name[16];
    int disconnects;
    int saves;
} ef;

static ev_t *disc_target;

static void e_send(void *ctx, const uint8_t *p, size_t n)
{
    if (ef.n_sent < MAX_SENT) {
        memcpy(ef.sent[ef.n_sent], p, n);
        ef.sent_n[ef.n_sent++] = n;
    }
}
static void e_disconnect(void *ctx)
{
    ef.disconnects++;
    if (disc_target) {
        ev_on_disconnect(disc_target);
    }
}
static void e_advertise(void *ctx, bool on, const char *name, const uint8_t addr[6])
{
    ef.advertising = on;
    snprintf(ef.adv_name, sizeof ef.adv_name, "%s", name);
}
static int64_t e_now(void *ctx) { return ef.now; }
static void e_save(void *ctx, const ev_state_t *st) { ef.saves++; }

static const ev_io_t eio = {
    .send = e_send,
    .disconnect = e_disconnect,
    .advertise = e_advertise,
    .now = e_now,
    .save = e_save,
};

static ev_t ev;

static void fresh(uint16_t mtu)
{
    memset(&ef, 0, sizeof ef);
    ef.now = 1767225600; /* 2026-01-01 */
    ev_state_t st;
    ev_state_fresh(&st, "SIM0042", ef.now);
    ev_init(&ev, &st, &eio, true);
    disc_target = &ev;
    ev_tick(&ev);
    ev_on_connect(&ev);
    ef.advertising = false; /* a connection ends the radio's advertising set */
    ev_on_mtu(&ev, mtu);
    ev_on_subscribe(&ev, true);
}

/* EversenseKit's EncodingOperations.encode then split, with chunkSize = maximumWriteValueLength = mtu - 3. */
static void app_write(const uint8_t *data, size_t n, uint16_t mtu)
{
    size_t max = (size_t)mtu - 3, c = max - 2, total = n / c + 1;
    uint8_t enc[2048];
    size_t e = 0, at = 0;
    for (size_t k = 1; k <= total; k++) {
        enc[e++] = (uint8_t)k;
        enc[e++] = (uint8_t)total;
        if (k == 1) {
            enc[e++] = 1;
        }
        size_t take = n - at < c ? n - at : c;
        memcpy(enc + e, data + at, take);
        e += take;
        at += take;
    }
    for (size_t i = 0; i < e; i += max) {
        ev_on_write(&ev, enc + i, e - i < max ? e - i : max);
    }
}

/* Drains the sim's notifications into one message, as PacketFraming.appendReceivedChunk does. */
static size_t app_read(uint8_t *out, size_t cap)
{
    size_t n = 0;
    int from = ef.n_sent;
    for (int guard = 0; guard < 2000; guard++) {
        ev_service(&ev);
        for (; from < ef.n_sent; from++) {
            const uint8_t *p = ef.sent[from];
            size_t h = n == 0 ? 3 : 2;
            if (ef.sent_n[from] < h || n + ef.sent_n[from] - h > cap) {
                return 0;
            }
            memcpy(out + n, p + h, ef.sent_n[from] - h);
            n += ef.sent_n[from] - h;
            if (p[0] == p[1]) {
                ef.n_sent = 0;
                return n;
            }
        }
    }
    return 0;
}

static size_t ask(const uint8_t *req, size_t n, uint8_t *out, size_t cap, uint16_t mtu)
{
    ef.n_sent = 0;
    app_write(req, n, mtu);
    return app_read(out, cap);
}

static uint16_t g16(const uint8_t *p) { return (uint16_t)(p[0] | p[1] << 8); }
static uint32_t g32(const uint8_t *p) { return p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24; }

static void test_time_and_framing(void)
{
    uint8_t t[8];
    ev_put_time(t, 946684800 + 1);
    static const uint8_t one_s[8] = {0x00, 0x04, 0, 0, 0, 0, 0, 0}; /* 1 s = 1024 ticks */
    CHECK_BYTES(t, 8, one_s, 8);
    CHECK(ev_get_time(t) == 946684800 + 1);

    CHECK(ev_chunk_count(17, 23) == 1);
    CHECK(ev_chunk_count(18, 23) == 2);
    CHECK(ev_chunk_count(EV_MSG_MAX, 23) > 0);
    uint8_t msg[40], out[32];
    for (int i = 0; i < 40; i++) {
        msg[i] = (uint8_t)i;
    }
    size_t k = ev_chunk(msg, 40, 23, 0, out);
    CHECK(k == 20 && out[0] == 1 && out[1] == 3 && out[2] == 1 && out[3] == 0);
    k = ev_chunk(msg, 40, 23, 2, out);
    CHECK(k == 2 + 40 - 17 - 18 && out[0] == 3 && out[1] == 3 && out[2] == 35);
}

static void test_ping_and_info(uint16_t mtu)
{
    fresh(mtu);
    CHECK(strcmp(ef.adv_name, "DSIM0042") == 0);
    uint8_t rsp[EV_MSG_MAX];
    static const uint8_t ping[2] = {0x02, 0x01};
    size_t n = ask(ping, 2, rsp, sizeof rsp, mtu);
    CHECK(n == 2 && rsp[0] == 0x42 && rsp[1] == 0x01);

    static const uint8_t info[2] = {0x02, 0x20};
    n = ask(info, 2, rsp, sizeof rsp, mtu);
    CHECK(n == 175 && rsp[0] == 0x42 && rsp[1] == 0x20);
    CHECK(memcmp(rsp + 2, "SIM0042", 8) == 0);
    CHECK(memcmp(rsp + 18, "DSIM0042", 9) == 0);
    CHECK(memcmp(rsp + 69, "01.06", 5) == 0); /* EversenseKit: communication protocol >= 1.06 */
    CHECK(rsp[103] == EV_SENSOR_ID_LEN);
    CHECK(ev_get_time(rsp + 43) == ef.now);
    CHECK(ev_get_time(rsp + 104 + 10) == ef.now); /* insertion date */
    CHECK(rsp[114 + 20] == 95);                    /* battery */
}

static void test_auth(void)
{
    fresh(185);
    uint8_t rsp[EV_MSG_MAX], req[256];
    req[0] = 0x09;
    req[1] = 0x01;
    memset(req + 2, 0xAA, 32);
    size_t n = ask(req, 34, rsp, sizeof rsp, 185);
    CHECK(n == 44 && rsp[0] == 0x0b && rsp[1] == 0x01);
    CHECK(memcmp(rsp + 2, "SIM0042", 8) == 0);
    CHECK(ev.auth == EV_AUTH_ASKED_WHOAMI);

    /* A certificate that spans writes: the stream's chunk headers are not at write starts. */
    req[1] = 0x02;
    for (int i = 2; i < 250; i++) {
        req[i] = (uint8_t)i;
    }
    n = ask(req, 250, rsp, sizeof rsp, 185);
    CHECK(n == 2 && rsp[0] == 0x0b && rsp[1] == 0x02);
    CHECK(ev.auth == EV_AUTH_GOT_IDENTITY);

    req[1] = 0x03;
    req[2] = 0x80;
    req[3] = 0x00;
    n = ask(req, 4 + 32 + 64 + 8 + 64, rsp, sizeof rsp, 185);
    CHECK(n == 2 && rsp[0] == 0x0b && rsp[1] == 0x03); /* no session key: EversenseKit gives up here */
    CHECK(ev.auth == EV_AUTH_STARTED);
}

static void test_long_write_small_mtu(void)
{
    fresh(23);
    uint8_t rsp[EV_MSG_MAX], req[200];
    req[0] = 0x09;
    req[1] = 0x02;
    for (int i = 2; i < 200; i++) {
        req[i] = (uint8_t)(i * 7);
    }
    size_t n = ask(req, 200, rsp, sizeof rsp, 23);
    CHECK(n == 2 && rsp[1] == 0x02);
    CHECK(ev.requests == 1);
}

static void test_glucose_log(uint16_t mtu)
{
    fresh(mtu);
    static const uint16_t g[] = {100, 104, 112, 125, 120, 108};
    for (size_t i = 0; i < sizeof g / sizeof g[0]; i++) {
        ev_add_reading(&ev, g[i]);
        ef.now += 300;
    }
    uint8_t rsp[EV_MSG_MAX];
    static const uint8_t range[3] = {0x02, 0x38, 13};
    size_t n = ask(range, 3, rsp, sizeof rsp, mtu);
    CHECK(n == 11 && rsp[0] == 0x42 && rsp[1] == 0x38 && rsp[2] == 13);
    CHECK(g32(rsp + 3) == 1 && g32(rsp + 7) == 6);

    uint8_t vals[11] = {0x02, 0x3a, 13};
    vals[3] = 2; /* from 2 to 6 */
    vals[7] = 6;
    n = ask(vals, 11, rsp, sizeof rsp, mtu);
    CHECK(n == 7 + 5 * 193 && rsp[0] == 0x62 && rsp[1] == 0x3a && rsp[6] == 13);
    const size_t L = EV_SENSOR_ID_LEN;
    for (int i = 0; i < 5; i++) {
        const uint8_t *r = rsp + 7 + i * 193;
        CHECK(g32(r) == (uint32_t)(i + 2));
        CHECK(ev_get_time(r + 4) == 1767225600 + 300 * (i + 1));
        CHECK(g16(r + 12 + L) == g[i + 1]);
    }
    CHECK(rsp[7 + 1 * 193 + 18 + L] == EV_TREND_UP);       /* 104 -> 112 */
    CHECK(rsp[7 + 2 * 193 + 18 + L] == EV_TREND_UP_FAST);  /* 112 -> 125 */
    CHECK(rsp[7 + 4 * 193 + 18 + L] == EV_TREND_DOWN_FAST); /* 120 -> 108 */

    /* The most a sync asks for: 21 records. */
    for (int i = 0; i < 30; i++) {
        ev_add_reading(&ev, 150);
    }
    vals[3] = 10;
    vals[7] = 30;
    n = ask(vals, 11, rsp, sizeof rsp, mtu);
    CHECK(n == 7 + 21 * 193);
    CHECK(g32(rsp + 2) == 21);
}

static void test_current_and_settings(void)
{
    fresh(185);
    ev_add_reading(&ev, 142);
    uint8_t rsp[EV_MSG_MAX];
    const size_t L = EV_SENSOR_ID_LEN;
    static const uint8_t cur[2] = {0x02, 0x1f};
    size_t n = ask(cur, 2, rsp, sizeof rsp, 185);
    CHECK(n == 210 + L && g16(rsp + 20 + L) == 142 && rsp[164 + L] == EV_TREND_FLAT);

    static const uint8_t sig[2] = {0x02, 0x1b};
    n = ask(sig, 2, rsp, sizeof rsp, 185);
    float coupling;
    memcpy(&coupling, rsp + 14 + L, 4);
    CHECK(n == 19 + L && (int)(coupling * 100 + 0.5f) == 80);

    static const uint8_t setHigh[4] = {0x03, 0x1d, 0x2c, 0x01}; /* 300 mg/dL */
    n = ask(setHigh, 4, rsp, sizeof rsp, 185);
    CHECK(n == 2 && rsp[0] == 0x43 && rsp[1] == 0x1d);
    static const uint8_t patient[2] = {0x02, 0x21};
    n = ask(patient, 2, rsp, sizeof rsp, 185);
    CHECK(n == 68 && g16(rsp + 60) == 300 && g16(rsp + 63) == 65 && g16(rsp + 45) == 300);

    uint8_t appv[18] = {0x03, 0x0e, '8', '.', '0', '.', '4'};
    n = ask(appv, sizeof appv, rsp, sizeof rsp, 185);
    CHECK(n == 2 && strcmp(ev.st.app_version, "8.0.4") == 0);

    uint8_t dt[13] = {0x03, 0x01};
    ev_put_time(dt + 2, ef.now + 3600);
    n = ask(dt, sizeof dt, rsp, sizeof rsp, 185);
    CHECK(n == 2 && ev.st.clock_offset == 3600);

    uint8_t cal[22] = {0x03, 0x0c};
    ev_put_time(cal + 2, ef.now);
    ev_put_time(cal + 10, ef.now);
    cal[18] = 110;
    cal[20] = 1;
    n = ask(cal, sizeof cal, rsp, sizeof rsp, 185);
    CHECK(n == 3 && rsp[1] == 0x0c && ev.st.calibrations == 1 && ev.st.last_cal == 110);

    static const uint8_t unknown[2] = {0x02, 0x7e};
    n = ask(unknown, 2, rsp, sizeof rsp, 185);
    CHECK(n == 4 && rsp[0] == 0xff);
}

static void test_pushes(void)
{
    fresh(185);
    uint8_t rsp[64];
    ev_add_reading(&ev, 120);
    ev_service(&ev);
    CHECK(ef.n_sent == 0); /* no session: nothing is pushed */

    ev.auth = EV_AUTH_SESSION;
    ef.now += 300;
    ev_add_reading(&ev, 130);
    size_t n = app_read(rsp, sizeof rsp);
    CHECK(n == 19 && rsp[0] == 0x44 && rsp[1] == 0x02 && rsp[10] == 95);
    CHECK(ev_get_time(rsp + 11) == ef.now);

    ev_set_alarm(&ev, 14); /* LowGlucoseAlarm */
    n = app_read(rsp, sizeof rsp);
    CHECK(n == 28 && rsp[0] == 0x44 && rsp[1] == 0x03 && rsp[2] == 14);
    static const uint8_t alerts[2] = {0x02, 0x22};
    n = ask(alerts, 2, rsp, sizeof rsp, 185);
    CHECK(n == 6 && rsp[2] == 1 && rsp[3] == 14);

    ef.now += EV_KEEPALIVE_EVERY;
    ev_tick(&ev);
    n = app_read(rsp, sizeof rsp);
    CHECK(n == 19 && rsp[1] == 0x02);
}

static void test_advertising(void)
{
    fresh(185);
    ev_set_signal_loss(&ev, true);
    CHECK(ef.disconnects == 1 && !ev.connected && !ef.advertising);
    ev_set_signal_loss(&ev, false);
    CHECK(ef.advertising);
    ev_add_reading(&ev, 99); /* a transmitter keeps logging while nothing is connected */
    CHECK(ev.st.n_rec == 1);
    ev_new_sensor(&ev, NULL);
    CHECK(ev.st.n_rec == 0 && strncmp(ev.st.serial, "SIM", 3) == 0 && ev_valid_serial(ev.st.serial));
    CHECK(!ev_valid_serial("sim1") && !ev_valid_serial("ABCDEFGH") && ev_valid_serial("306366"));

    char json[1024];
    CHECK(ev_status_json(&ev, json, sizeof json) > 0 && strstr(json, "\"keyExchange\":false"));
}

static void g_send(void *ctx, cgm_chr_t chr, const uint8_t *p, size_t n) {}
static void g_disc(void *ctx) {}
static bool g_adv;
static void g_advertise(void *ctx, bool on, const char *name, const uint8_t addr[6]) { g_adv |= on; }
static void g_reading(void *ctx, const cgm_reading_t *r) { ev_add_reading(&ev, r->glucose); }

/* The glucose model makes the readings; the 365's radio is eversense.c's, never the Dexcom one. */
static void test_fed_by_glucose_model(void)
{
    fresh(185);
    static const cgm_io_t gio = {
        .send = g_send, .disconnect = g_disc, .advertise = g_advertise, .now = e_now, .on_reading = g_reading,
    };
    static cgm_t c;
    cgm_state_t st;
    cgm_state_fresh(&st, CGM_E365, ev.st.serial, ef.now);
    st.glucose = 150;
    cgm_init(&c, &st, &gio);
    char name[16];
    cgm_name(&c.st, name);
    CHECK(strcmp(name, "DSIM0042") == 0);
    CHECK(cgm_current_state(&c.st, ef.now) == CGM_STATE_OK);
    g_adv = false;
    for (int i = 0; i < 3 * 300; i++) {
        cgm_tick(&c);
        ef.now++;
    }
    CHECK(ev.st.n_rec == 3 && ev.st.rec[2].glucose == 150);
    CHECK(!g_adv);
    CHECK(cgm_current_state(&c.st, ef.now + 364 * 86400) == CGM_STATE_OK);
    CHECK(cgm_current_state(&c.st, ef.now + 366 * 86400) == CGM_STATE_G7_SESSION_ENDED);
}

void test_eversense_all(void)
{
    test_time_and_framing();
    test_ping_and_info(23);
    test_ping_and_info(185);
    test_auth();
    test_long_write_small_mtu();
    test_glucose_log(23);
    test_glucose_log(247);
    test_current_and_settings();
    test_pushes();
    test_advertising();
    test_fed_by_glucose_model();
}
