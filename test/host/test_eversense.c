/* Host tests for the simulated Eversense 365 and E3 (components/cgmsim/src/eversense.c).
 *
 * The client side mirrors EversenseKit: EncodingOperations.encode/split for the 365's writes,
 * PacketFraming.appendReceivedChunk for the notifications, BasePacket.checkPacket and the
 * packets' parse offsets.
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

static char dbg[4][64];
static int n_dbg;

static void e_debug(void *ctx, const char *msg)
{
    if (n_dbg < 4) {
        snprintf(dbg[n_dbg++], sizeof dbg[0], "%s", msg);
    }
}

static void fresh_model(ev_model_t model, uint16_t mtu)
{
    memset(&ef, 0, sizeof ef);
    ef.now = 1767225600; /* 2026-01-01 */
    ev_state_t st;
    ev_state_fresh(&st, model, model == EV_MODEL_E3 ? "9000042" : "SIM0042", ef.now);
    ev_init(&ev, &st, &eio, true);
    disc_target = &ev;
    ev_tick(&ev);
    ev_on_connect(&ev);
    ef.advertising = false; /* a connection ends the radio's advertising set */
    ev_on_mtu(&ev, mtu);
    ev_on_subscribe(&ev, true);
}

static void fresh(uint16_t mtu)
{
    fresh_model(EV_MODEL_365, mtu);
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
    ev_new_sensor(&ev, EV_MODEL_365, NULL);
    CHECK(ev.st.n_rec == 0 && strncmp(ev.st.serial, "SIM", 3) == 0 && ev_valid_serial(EV_MODEL_365, ev.st.serial));
    CHECK(!ev_valid_serial(EV_MODEL_365, "sim1") && !ev_valid_serial(EV_MODEL_365, "ABCDEFGH") &&
          ev_valid_serial(EV_MODEL_365, "306366"));
    ev_new_sensor(&ev, EV_MODEL_E3, NULL);
    CHECK(ev.st.model == EV_MODEL_E3 && strlen(ev.st.serial) == 7 && ev_valid_serial(EV_MODEL_E3, ev.st.serial));
    CHECK(!ev_valid_serial(EV_MODEL_E3, "SIM1234") && ev_valid_serial(EV_MODEL_E3, "306366"));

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

    cgm_state_fresh(&st, CGM_E3, "9000042", ef.now);
    cgm_init(&c, &st, &gio);
    cgm_name(&c.st, name);
    CHECK(strcmp(name, "D9000042") == 0 && cgm_is_eversense(CGM_E3));
    CHECK(cgm_current_state(&c.st, ef.now + 179 * 86400) == CGM_STATE_OK);
    CHECK(cgm_current_state(&c.st, ef.now + 181 * 86400) == CGM_STATE_G7_SESSION_ENDED);
}

/* ---- the E3 ------------------------------------------------------------------- */

/* BinaryOperations.generateChecksumCRC16, as EversenseKit writes it. */
static uint16_t kit_crc(const uint8_t *p, size_t n)
{
    uint16_t crc = 65535;
    for (size_t i = 0; i < n; i++) {
        uint16_t b = p[i];
        for (int k = 0; k < 8; k++) {
            uint16_t x = (uint16_t)((crc >> 15) ^ (b >> 7));
            crc = (uint16_t)(crc << 1);
            if (x) {
                crc ^= 4129;
            }
            b = (uint16_t)((b << 1) & 0xff);
        }
    }
    return crc;
}

static size_t e3_req(uint8_t *out, const uint8_t *body, size_t n)
{
    memcpy(out, body, n);
    uint16_t c = kit_crc(out, n);
    out[n] = (uint8_t)c;
    out[n + 1] = (uint8_t)(c >> 8);
    return n + 2;
}

/* One write, one notification: checkPacket(doChecksum: true) on it, then what parseResponse gets
 * (the type byte and the CRC dropped). Returns its length, or -1 for an error answer (0x80). */
static int e3_ask(const uint8_t *body, size_t n, uint8_t want_type, uint8_t *data)
{
    uint8_t req[32];
    size_t k = e3_req(req, body, n);
    int before = ef.n_sent;
    ev_on_write(&ev, req, k);
    ev_service(&ev);
    if (ef.n_sent != before + 1) {
        return -2;
    }
    const uint8_t *p = ef.sent[before];
    size_t pn = ef.sent_n[before];
    if (pn >= 1 && p[0] == EV_E3_ERROR) {
        if (data) {
            memcpy(data, p, pn);
        }
        return -1;
    }
    if (pn < 3 || p[0] != want_type || kit_crc(p, pn - 2) != (uint16_t)(p[pn - 2] | p[pn - 1] << 8)) {
        return -3;
    }
    memcpy(data, p + 1, pn - 3);
    return (int)(pn - 3);
}

static int e3_reg(uint8_t cmd, uint16_t addr, const uint8_t *v, size_t vn, uint8_t *data)
{
    uint8_t b[8] = {cmd, (uint8_t)addr, (uint8_t)(addr >> 8), 0};
    memcpy(b + 4, v, vn);
    return e3_ask(b, 4 + vn, (uint8_t)(cmd | 0x80), data);
}

/* BinaryOperations.toDateComponents / toTimeComponents */
static void kit_date(const uint8_t *p, int *y, int *mo, int *d, int *h, int *mi, int *s)
{
    *d = p[0] & 31;
    *y = (p[1] >> 1) + 2000;
    *mo = (p[0] >> 5) + (p[1] % 2 == 1 ? 8 : 0);
    *h = p[3] >> 3;
    *mi = ((p[3] & 7) << 3) | (p[2] >> 5);
    *s = (p[2] & 31) * 2;
}

static void test_e3_dates_and_crc(void)
{
    /* CRC-16/CCITT-FALSE's check value */
    CHECK(ev_crc16((const uint8_t *)"123456789", 9) == 0x29b1);
    CHECK(kit_crc((const uint8_t *)"123456789", 9) == 0x29b1);
    uint8_t ping[] = {0x01};
    CHECK(ev_crc16(ping, 1) == kit_crc(ping, 1));

    /* 2026-08-15 13:47:22 UTC: toDateArray / toTimeArray give 0f 35 eb 6d */
    uint8_t dt[4];
    ev_e3_put_datetime(dt, 1786801642);
    CHECK(dt[0] == 0x0f && dt[1] == 0x35 && dt[2] == 0xeb && dt[3] == 0x6d);
    CHECK(ev_e3_get_datetime(dt) == 1786801642);
    int y, mo, d, h, mi, s;
    kit_date(dt, &y, &mo, &d, &h, &mi, &s);
    CHECK(y == 2026 && mo == 8 && d == 15 && h == 13 && mi == 47 && s == 22);
    for (int64_t t = 946684800; t < 946684800 + 40LL * 365 * 86400; t += 86400 * 37 + 3601 * 5 + 2) {
        ev_e3_put_datetime(dt, t);
        CHECK(ev_e3_get_datetime(dt) == t - t % 2); /* seconds / 2 */
    }
}

static void test_e3_sync(void)
{
    fresh_model(EV_MODEL_E3, 23);
    uint8_t d[32];
    char name[16];
    ev_name(&ev.st, name);
    CHECK(strcmp(name, "D9000042") == 0);

    uint8_t bond[] = {EV_E3_SAVE_BONDING};
    CHECK(e3_ask(bond, 1, 0xe9, d) == 0);
    uint8_t ping[] = {EV_E3_PING};
    CHECK(e3_ask(ping, 1, 0x81, d) >= 4 && g32(d) == 9000042);

    /* GetCurrentDateTime: date, time, zone, sign */
    uint8_t get_dt[] = {EV_E3_GET_DATETIME};
    CHECK(e3_ask(get_dt, 1, 0x99, d) == 7);
    CHECK(ev_e3_get_datetime(d) == ef.now);
    /* SetCurrentDateTime from a phone at UTC-05:30, 90 s ahead of the board */
    uint8_t set[8] = {EV_E3_SET_DATETIME};
    ev_e3_put_datetime(set + 1, ef.now + 90);
    set[5] = (uint8_t)((30 & 7) << 5);
    set[6] = (uint8_t)(5 << 3 | 30 >> 3);
    set[7] = 255;
    CHECK(e3_ask(set, 8, 0x87, d) == 0);
    CHECK(ev.st.clock_offset == 90 && ev.st.tz_offset == -(5 * 3600 + 30 * 60));
    CHECK(e3_ask(get_dt, 1, 0x99, d) == 7);
    CHECK(ev_e3_get_datetime(d) == ef.now + 90 && d[4] == set[5] && d[5] == set[6] && d[6] == 255);

    CHECK(e3_reg(EV_E3_READ_1, EV_E3_REG_MMA_FEATURES, NULL, 0, d) == 4);
    CHECK(e3_reg(EV_E3_READ_1, EV_E3_REG_BATTERY, NULL, 0, d) == 4 && d[3] == 10); /* 95 % */
    ev_set_battery(&ev, 30);
    CHECK(e3_reg(EV_E3_READ_1, EV_E3_REG_BATTERY, NULL, 0, d) == 4 && d[3] == 3); /* 25 % */
    CHECK(e3_reg(EV_E3_READ_4, EV_E3_REG_SENSOR_ID, NULL, 0, d) == 7 && memcmp(d + 3, ev.st.sensor_id, 4) == 0);
    CHECK(e3_reg(EV_E3_READ_4, EV_E3_REG_SW_VERSION, NULL, 0, d) == 7 && memcmp(d + 3, "6.03", 4) == 0);
    CHECK(e3_reg(EV_E3_READ_4, EV_E3_REG_SW_VERSION_EXT, NULL, 0, d) == 7);
    CHECK(e3_reg(EV_E3_READ_2, EV_E3_REG_SIGNAL_RAW, NULL, 0, d) == 5 && g16(d + 3) == 800); /* "Good" */
    CHECK(e3_reg(EV_E3_READ_1, EV_E3_REG_ONE_CAL_PHASE, NULL, 0, d) == 4 && d[3] == EV_E3_ON);
    CHECK(e3_reg(EV_E3_READ_1, EV_E3_REG_CAL_PHASE, NULL, 0, d) == 4 && d[3] == 2);
    CHECK(e3_reg(EV_E3_READ_1, EV_E3_REG_CAL_READINESS, NULL, 0, d) == 4 && d[3] == 0);
    CHECK(e3_reg(EV_E3_READ_2, EV_E3_REG_CALS_IN_PHASE, NULL, 0, d) == 5 && g16(d + 3) == 0);

    /* The insertion date and time, from two registers */
    uint8_t ins[4];
    CHECK(e3_reg(EV_E3_READ_2, EV_E3_REG_INSERTION_DATE, NULL, 0, d) == 5);
    memcpy(ins, d + 3, 2);
    CHECK(e3_reg(EV_E3_READ_2, EV_E3_REG_INSERTION_TIME, NULL, 0, d) == 5);
    memcpy(ins + 2, d + 3, 2);
    CHECK(ev_e3_get_datetime(ins) == ev.st.inserted + 90);

    /* SetAppVersionPacket.parseAppVersion("8.0.1") */
    uint8_t appv[] = {1, 0, 0, 8};
    CHECK(e3_reg(EV_E3_WRITE_4, EV_E3_REG_APP_VERSION, appv, 4, d) == 3);
    CHECK(strcmp(ev.st.app_version, "8.0.1") == 0);

    CHECK(e3_reg(EV_E3_READ_1, EV_E3_REG_VIBRATE, NULL, 0, d) == 4 && d[3] == EV_E3_ON);
    uint8_t off = 0, on = EV_E3_ON;
    CHECK(e3_reg(EV_E3_WRITE_1, EV_E3_REG_VIBRATE, &off, 1, d) == 3 && !ev.st.vibrate);
    CHECK(e3_reg(EV_E3_WRITE_1, EV_E3_REG_RATE_FALL_ON, &on, 1, d) == 3 && ev.st.rate_fall_on);
    CHECK(e3_reg(EV_E3_READ_1, EV_E3_REG_RATE_FALL_ON, NULL, 0, d) == 4 && d[3] == EV_E3_ON);
    uint8_t thr = 30;
    CHECK(e3_reg(EV_E3_WRITE_1, EV_E3_REG_RATE_RISE, &thr, 1, d) == 3 && ev.st.rate_rise == 30);
    uint8_t low[2] = {60, 0};
    CHECK(e3_reg(EV_E3_WRITE_2, EV_E3_REG_LOW_ALARM, low, 2, d) == 3 && ev.st.low_alarm == 60);
    CHECK(e3_reg(EV_E3_READ_2, EV_E3_REG_LOW_ALARM, NULL, 0, d) == 5 && g16(d + 3) == 60);
    uint8_t rep = 45;
    CHECK(e3_reg(EV_E3_WRITE_1, EV_E3_REG_HIGH_REPEAT_NIGHT, &rep, 1, d) == 3 && ev.st.high_repeat == 45);
    CHECK(e3_reg(EV_E3_READ_1, EV_E3_REG_HIGH_REPEAT_DAY, NULL, 0, d) == 4 && d[3] == 45);
    uint8_t bled[2] = {0x2c, 0x01};
    CHECK(e3_reg(EV_E3_WRITE_2, EV_E3_REG_BLE_DISCONNECT, bled, 2, d) == 3 && ev.st.ble_disconnect == 300);

    /* A register EversenseKit never reads, a wrong width, and a bad CRC: errors, as EversenseE3.handleError reads them */
    CHECK(e3_reg(EV_E3_READ_1, 0x0006, NULL, 0, d) == -1 && (d[2] | d[3] << 8) == EV_E3_ERR_INVALID_COMMAND);
    CHECK(e3_reg(EV_E3_READ_2, EV_E3_REG_BATTERY, NULL, 0, d) == -1);
    uint8_t bad[] = {EV_E3_PING, 0x00, 0x00};
    int before = ef.n_sent;
    ev_on_write(&ev, bad, sizeof bad);
    ev_service(&ev);
    CHECK(ef.n_sent == before + 1 && ef.sent[before][0] == EV_E3_ERROR &&
          (ef.sent[before][2] | ef.sent[before][3] << 8) == EV_E3_ERR_INVALID_CRC);

    uint8_t alerts[] = {EV_E3_ALERTS_STATUS};
    CHECK(e3_ask(alerts, 1, 0x90, d) == 13);
    for (int i = 0; i < 13; i++) {
        CHECK(d[i] == 0);
    }
    uint8_t diag[] = {EV_E3_ENTER_DIAG};
    CHECK(e3_ask(diag, 1, 0xf6, d) == 0);

    /* SetBloodGlucosePointPacket: two timestamps, the glucose, 00 00 00 55 */
    uint8_t cal[16] = {EV_E3_CALIBRATE};
    ev_e3_put_datetime(cal + 1, ef.now - 60);
    ev_e3_put_datetime(cal + 5, ef.now);
    cal[9] = 112;
    cal[13] = 0x55;
    CHECK(e3_ask(cal, 14, 0xbc, d) == 0);
    CHECK(ev.st.calibrations == 1 && ev.st.last_cal == 112 && ev.st.last_cal_t == ef.now - 60);
    CHECK(e3_reg(EV_E3_READ_2, EV_E3_REG_CALS_IN_PHASE, NULL, 0, d) == 5 && g16(d + 3) == 1);
    uint8_t lc[4];
    CHECK(e3_reg(EV_E3_READ_2, EV_E3_REG_LAST_CAL_DATE, NULL, 0, d) == 5);
    memcpy(lc, d + 3, 2);
    CHECK(e3_reg(EV_E3_READ_2, EV_E3_REG_LAST_CAL_TIME, NULL, 0, d) == 5);
    memcpy(lc + 2, d + 3, 2);
    CHECK(ev_e3_get_datetime(lc) == ef.now - 60);

    char json[1024];
    CHECK(ev_status_json(&ev, json, sizeof json) > 0 && strstr(json, "\"model\":\"E3\""));
}

static void test_e3_glucose(void)
{
    fresh_model(EV_MODEL_E3, 23);
    uint8_t d[32];
    uint8_t range[] = {EV_E3_GLUCOSE_RANGE};
    CHECK(e3_ask(range, 1, 0x8e, d) == 6 && (d[3] | d[4] << 8 | d[5] << 16) == 0);
    uint16_t g[] = {100, 104, 111, 125};
    for (int i = 0; i < 4; i++) {
        ef.now += 300;
        ev_add_reading(&ev, g[i]);
    }
    /* GetCurrentGlucosePacket: date at 3, time at 5, glucose at 8, trend at 12 */
    uint8_t cur[] = {EV_E3_CURRENT_GLUCOSE};
    CHECK(e3_ask(cur, 1, 0x88, d) >= 13);
    CHECK(g16(d + 8) == 125 && d[12] == EV_TREND_UP_FAST && ev_e3_get_datetime(d + 3) == ef.now);
    /* GetLogRangePacket(.bloodGlucose): two 24-bit record numbers */
    CHECK(e3_ask(range, 1, 0x8e, d) == 6);
    uint32_t from = d[0] | d[1] << 8 | d[2] << 16, to = d[3] | d[4] << 8 | d[5] << 16;
    CHECK(from == 1 && to == 4);
    /* GetGlucoseLogPacket(index:): [0x70, index, index] */
    for (uint32_t i = from; i <= to; i++) {
        uint8_t q[7] = {EV_E3_GLUCOSE_LOG, (uint8_t)i, 0, 0, (uint8_t)i, 0, 0};
        CHECK(e3_ask(q, 7, 0xf0, d) >= 9);
        CHECK((uint32_t)(d[0] | d[1] << 8 | d[2] << 16) == i && g16(d + 7) == g[i - 1]);
        CHECK(ev_e3_get_datetime(d + 3) == ev.st.rec[i - 1].t);
    }
    uint8_t q[7] = {EV_E3_GLUCOSE_LOG, 9, 0, 0, 9, 0, 0};
    CHECK(e3_ask(q, 7, 0xf0, d) == -1);

    /* No key exchange to wait for: the keepalive (0x50) goes out with each reading and once a minute */
    ef.n_sent = 0;
    ef.now += 300;
    ev_add_reading(&ev, 130);
    ev_service(&ev);
    CHECK(ef.n_sent == 1 && ef.sent[0][0] == EV_E3_KEEPALIVE_ID && ef.sent_n[0] == 3);
    ef.now += EV_KEEPALIVE_EVERY;
    ev_tick(&ev);
    ev_service(&ev);
    CHECK(ef.n_sent == 2 && ef.sent[1][0] == EV_E3_KEEPALIVE_ID);
    ev_set_alarm(&ev, 14);
    ev_service(&ev);
    CHECK(ef.n_sent == 2);
}

static void test_debug_lines(void)
{
    fresh_model(EV_MODEL_E3, 23);
    ev_io_t io = eio;
    io.debug = e_debug;
    ev.io = &io;
    n_dbg = 0;
    uint8_t ping[3] = {EV_E3_PING};
    uint16_t crc = ev_crc16(ping, 1);
    ping[1] = (uint8_t)crc;
    ping[2] = (uint8_t)(crc >> 8);
    ev_on_write(&ev, ping, 3);
    ev_service(&ev);
    CHECK(n_dbg == 2);
    char want[64];
    snprintf(want, sizeof want, "rx 01 %02x %02x (3 bytes)", ping[1], ping[2]);
    CHECK(strcmp(dbg[0], want) == 0);
    CHECK(strncmp(dbg[1], "tx 81 ", 6) == 0);

    fresh(23);
    ev.io = &io;
    n_dbg = 0;
    uint8_t first[12] = {1, 2, 1, 9, 9, 9, 9, 9, 9, 9, 9, 9};
    ev_on_write(&ev, first, sizeof first);
    CHECK(n_dbg == 1 && strcmp(dbg[0], "rx 01 02 01 09 09 09 09 09 ... (12 bytes)") == 0);
    ev.io = &eio;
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
    test_e3_dates_and_crc();
    test_e3_sync();
    test_e3_glucose();
    test_debug_lines();
}
