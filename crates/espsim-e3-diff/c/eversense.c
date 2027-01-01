/*
 * A simulated Eversense 365 or E3 transmitter: see eversense.h and the README
 * ("Eversense 365 and E3").
 *
 * TEST EQUIPMENT ONLY: the readings are made up. Not medical advice.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include "eversense.h"

#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "dash.h" /* dash_random */

#define BURST 6        /* notifications per ev_service call */
#define RX_QUIET 3     /* ev_service calls with no write before a full-length last write ends a message */
#define UNIX_2000 946684800
#define MODEL 102985001
#define FW_VERSION "05.00.01.07M"
#define FW_VERSION_LONG "05.00.01.07M-06"
#define FW_OTHER "01.00.01.02"
#define COMM_VERSION "01.06" /* 1.06 and later: EversenseKit reads log ranges with 0x38 */
#define E3_VERSION "6.03"     /* 4 ASCII characters; a made-up E3 firmware version */
#define E3_VERSION_EXT "0001"
#define E3_CAL_PHASE_DAILY 2
#define E3_CAL_READY 0

static void put16(uint8_t *p, uint16_t v)
{
    p[0] = (uint8_t)v;
    p[1] = (uint8_t)(v >> 8);
}

static void put32(uint8_t *p, uint32_t v)
{
    put16(p, (uint16_t)v);
    put16(p + 2, (uint16_t)(v >> 16));
}

static void putf(uint8_t *p, float f)
{
    uint32_t v;
    memcpy(&v, &f, 4);
    put32(p, v);
}

static uint16_t get16(const uint8_t *p)
{
    return (uint16_t)(p[0] | p[1] << 8);
}

static uint32_t get32(const uint8_t *p)
{
    return p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24;
}

static void putstr(uint8_t *p, size_t cap, const char *s)
{
    memset(p, 0, cap);
    size_t n = strlen(s);
    memcpy(p, s, n < cap ? n : cap);
}

void ev_put_time(uint8_t out[8], int64_t unix_s)
{
    uint64_t v = (uint64_t)((unix_s - UNIX_2000) * 1024);
    for (int i = 0; i < 8; i++) {
        out[i] = (uint8_t)(v >> (8 * i));
    }
}

int64_t ev_get_time(const uint8_t in[8])
{
    uint64_t v = 0;
    for (int i = 0; i < 8; i++) {
        v |= (uint64_t)in[i] << (8 * i);
    }
    return (int64_t)v / 1024 + UNIX_2000;
}

static void logf_(ev_t *e, const char *fmt, ...) __attribute__((format(printf, 2, 3)));
static void logf_(ev_t *e, const char *fmt, ...)
{
    if (!e->io->log) {
        return;
    }
    char buf[160];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(buf, sizeof buf, fmt, ap);
    va_end(ap);
    e->io->log(e->io->ctx, buf);
}

static void logd_bytes(ev_t *e, const char *dir, const uint8_t *p, size_t n)
{
    if (!e->io->debug) {
        return;
    }
    char buf[64];
    int k = snprintf(buf, sizeof buf, "%s", dir);
    for (size_t i = 0; i < n && i < 8; i++) {
        k += snprintf(buf + k, sizeof buf - (size_t)k, " %02x", p[i]);
    }
    snprintf(buf + k, sizeof buf - (size_t)k, "%s (%u bytes)", n > 8 ? " ..." : "", (unsigned)n);
    e->io->debug(e->io->ctx, buf);
}

static void send_(ev_t *e, const uint8_t *p, size_t n)
{
    logd_bytes(e, "tx", p, n);
    e->io->send(e->io->ctx, p, n);
}

static int64_t now_of(const ev_t *e)
{
    return e->io->now(e->io->ctx);
}

static void save(ev_t *e)
{
    if (e->io->save) {
        e->io->save(e->io->ctx, &e->st);
    }
}

bool ev_valid_serial(ev_model_t model, const char *s)
{
    size_t n = s ? strlen(s) : 0;
    if (n < 4 || n > EV_SERIAL_LEN) {
        return false;
    }
    for (size_t i = 0; i < n; i++) {
        bool digit = s[i] >= '0' && s[i] <= '9';
        if (!digit && (model == EV_MODEL_E3 || s[i] < 'A' || s[i] > 'Z')) {
            return false;
        }
    }
    return true;
}

void ev_name(const ev_state_t *st, char out[16])
{
    snprintf(out, 16, "D%s", st->serial);
}

void ev_state_fresh(ev_state_t *st, ev_model_t model, const char *serial, int64_t now)
{
    memset(st, 0, sizeof *st);
    st->version = EV_STATE_VERSION;
    st->model = (uint8_t)model;
    if (ev_valid_serial(model, serial)) {
        snprintf(st->serial, sizeof st->serial, "%s", serial);
    } else {
        uint8_t r[3];
        dash_random(r, sizeof r);
        uint32_t v = (uint32_t)(r[0] << 16 | r[1] << 8 | r[2]);
        if (model == EV_MODEL_E3) {
            snprintf(st->serial, sizeof st->serial, "9%06u", (unsigned)(v % 1000000));
        } else {
            snprintf(st->serial, sizeof st->serial, "SIM%04u", (unsigned)(v % 10000));
        }
    }
    dash_random(st->addr, 6);
    st->addr[5] |= 0xc0; /* a random static address */
    dash_random(st->sensor_id, sizeof st->sensor_id);
    st->activated = now;
    st->inserted = now;
    st->battery = 95;
    st->signal = 80;
    st->alarm = EV_NO_ALARM;
    st->ble_disconnect = 300;
    st->low_target = 70;
    st->high_target = 180;
    st->rate_fall = 25;
    st->rate_rise = 25;
    st->pred_low_time = 20;
    st->pred_high_time = 20;
    st->high_alarm_on = true;
    st->high_alarm = 250;
    st->high_repeat = 30;
    st->low_alarm = 65;
    st->low_repeat = 15;
    st->vibrate = true;
}

int64_t ev_transmitter_time(const ev_state_t *st, int64_t now)
{
    return now + st->clock_offset;
}

/* ---- framing ------------------------------------------------------------------ */

/* Each notification is one chunk: [1, total, 1] before the first's data, [i, total] before the others'.
 * EversenseKit takes the message as complete when a chunk's first two bytes are equal. */
uint8_t ev_chunk_count(size_t len, uint16_t mtu)
{
    size_t first = (size_t)mtu - 6, rest = (size_t)mtu - 5;
    if (len <= first) {
        return 1;
    }
    size_t n = 1 + (len - first + rest - 1) / rest;
    return n > 255 ? 0 : (uint8_t)n;
}

size_t ev_chunk(const uint8_t *msg, size_t len, uint16_t mtu, uint8_t i, uint8_t *out)
{
    size_t first = (size_t)mtu - 6, rest = (size_t)mtu - 5;
    uint8_t total = ev_chunk_count(len, mtu);
    if (i >= total) {
        return 0;
    }
    size_t from = i == 0 ? 0 : first + (size_t)(i - 1) * rest;
    size_t n = i == 0 ? first : rest;
    if (from + n > len) {
        n = len - from;
    }
    size_t h = 0;
    out[h++] = (uint8_t)(i + 1);
    out[h++] = total;
    if (i == 0) {
        out[h++] = 1;
    }
    memcpy(out + h, msg + from, n);
    return h + n;
}

static uint16_t mtu_of(const ev_t *e)
{
    return e->mtu < 23 ? 23 : e->mtu > EV_MTU_MAX ? EV_MTU_MAX : e->mtu;
}

/* The message is already in buf (e->tx or e->px). */
static bool queue(ev_t *e, size_t n, size_t *len, uint8_t *chunk, uint8_t *total)
{
    uint8_t t = e->st.model == EV_MODEL_E3 ? (n + 3 <= mtu_of(e) ? 1 : 0) : ev_chunk_count(n, mtu_of(e));
    if (!t) {
        logf_(e, "a %u-byte message does not fit the link: dropped", (unsigned)n);
        *len = 0;
        return false;
    }
    *len = n;
    *chunk = 0;
    *total = t;
    return true;
}

static bool tx_busy(const ev_t *e)
{
    return e->tx_len && e->tx_chunk < e->tx_total;
}

static bool px_busy(const ev_t *e)
{
    return e->px_len && e->px_chunk < e->px_total;
}

/*
 * The app's writes: EversenseKit frames the whole message ([1, N, 1] before the first chunk's data,
 * [k, N] before each other's, mtu - 5 bytes of data a chunk) and then cuts that stream into writes of
 * mtu - 3 bytes, so a chunk's header need not start a write. This reads it as that stream first;
 * failing that, as one chunk a write. 1: complete, 0: more to come, -1: not a message.
 */
static int deframe_stream(const ev_t *e, bool quiet, uint8_t *out, size_t *out_len)
{
    const uint8_t *rx = e->rx;
    size_t len = e->rx_len, max = (size_t)mtu_of(e) - 3, c = max - 2;
    uint8_t total = rx[1];
    if (total == 1) {
        *out_len = len - 3;
        memcpy(out, rx + 3, *out_len);
        return 1;
    }
    size_t n = 0, pos = 3;
    size_t take = len - pos < c ? len - pos : c;
    memcpy(out + n, rx + pos, take);
    n += take;
    pos += take;
    for (uint8_t k = 2; k <= total; k++) {
        if (pos + 2 > len) {
            return 0;
        }
        if (rx[pos] != k || rx[pos + 1] != total) {
            return -1;
        }
        pos += 2;
        take = len - pos < c ? len - pos : c;
        if (n + take > EV_RX_MAX) {
            return -1;
        }
        memcpy(out + n, rx + pos, take);
        n += take;
        pos += take;
    }
    size_t last_write = e->rx_ends[e->rx_writes - 1] - (e->rx_writes > 1 ? e->rx_ends[e->rx_writes - 2] : 0);
    if (last_write < max || quiet) {
        *out_len = n;
        return 1;
    }
    return 0;
}

static int deframe_writes(const ev_t *e, uint8_t *out, size_t *out_len)
{
    uint8_t total = e->rx[1];
    size_t n = 0, start = 0;
    for (uint8_t w = 0; w < e->rx_writes; w++) {
        size_t end = e->rx_ends[w], h = w == 0 ? 3 : 2;
        if (end - start < h || e->rx[start] != w + 1 || e->rx[start + 1] != total) {
            return -1;
        }
        memcpy(out + n, e->rx + start + h, end - start - h);
        n += end - start - h;
        start = end;
    }
    if (e->rx_writes == total) {
        *out_len = n;
        return 1;
    }
    return e->rx_writes < total ? 0 : -1;
}

static void handle(ev_t *e, const uint8_t *m, size_t n);

static void rx_reset(ev_t *e)
{
    e->rx_len = 0;
    e->rx_writes = 0;
    e->rx_quiet = 0;
}

/* 1: a message was handled, 0: more to come, -1: dropped. */
static int rx_try(ev_t *e, bool quiet)
{
    static uint8_t msg[EV_RX_MAX];
    size_t n = 0;
    int r = deframe_stream(e, quiet, msg, &n);
    if (r < 0 || (r == 0 && quiet)) {
        int w = deframe_writes(e, msg, &n);
        r = w == 1 ? 1 : r < 0 && w < 0 ? -1 : 0;
    }
    if (r < 0) {
        logf_(e, "%u written bytes in %u writes are not a message: dropped", (unsigned)e->rx_len,
              (unsigned)e->rx_writes);
        rx_reset(e);
    } else if (r > 0) {
        rx_reset(e);
        handle(e, msg, n);
    }
    return r;
}

static bool rx_add(ev_t *e, const uint8_t *p, size_t n)
{
    if (e->rx_len + n > sizeof e->rx || e->rx_writes >= sizeof e->rx_ends / sizeof e->rx_ends[0]) {
        logf_(e, "a message longer than %u bytes: dropped", (unsigned)sizeof e->rx);
        rx_reset(e);
        return false;
    }
    memcpy(e->rx + e->rx_len, p, n);
    e->rx_len += n;
    e->rx_ends[e->rx_writes++] = (uint16_t)e->rx_len;
    e->rx_quiet = 0;
    return true;
}

static void e3_on_write(ev_t *e, const uint8_t *p, size_t n);

void ev_on_write(ev_t *e, const uint8_t *p, size_t n)
{
    if (!e->on || !e->connected || n == 0) {
        return;
    }
    logd_bytes(e, "rx", p, n);
    if (e->st.model == EV_MODEL_E3) {
        e3_on_write(e, p, n);
        return;
    }
    bool start = n >= 3 && p[0] == 1 && p[2] == 1 && p[1] >= 1;
    bool fresh = e->rx_len == 0;
    if (fresh && !start) {
        logf_(e, "a write that starts no message: dropped");
        return;
    }
    if (!rx_add(e, p, n)) {
        return;
    }
    if (rx_try(e, false) < 0 && !fresh && start && rx_add(e, p, n)) {
        rx_try(e, false); /* what was dropped was an unfinished message before this one */
    }
}

/* ---- answers ------------------------------------------------------------------- */

static const ev_rec_t *latest(const ev_t *e)
{
    return e->st.n_rec ? &e->st.rec[e->st.n_rec - 1] : NULL;
}

static size_t error_rsp(const uint8_t *req, size_t n, uint8_t *out)
{
    out[0] = EV_RSP_ERROR;
    out[1] = n > 0 ? req[0] : 0;
    out[2] = n > 1 ? req[1] : 0;
    out[3] = 0x01;
    return 4;
}

static size_t sensor_info(const ev_t *e, uint8_t *out)
{
    const ev_state_t *st = &e->st;
    const size_t L = EV_SENSOR_ID_LEN;
    int64_t now = ev_transmitter_time(st, now_of(e));
    char name[16];
    ev_name(st, name);
    memset(out, 0, 155 + 2 * L);
    out[0] = EV_RSP_READ;
    out[1] = EV_READ_SENSOR_INFO;
    putstr(out + 2, 16, st->serial);
    putstr(out + 18, 25, name);
    ev_put_time(out + 43, now);
    put32(out + 51, MODEL);
    putstr(out + 55, 14, FW_VERSION);
    putstr(out + 69, 6, COMM_VERSION);
    putstr(out + 75, 6, "01.00"); /* register map */
    putstr(out + 81, 6, "01.00"); /* log map */
    putstr(out + 87, 6, "01.00"); /* push map */
    out[95] = 1;                  /* MMA functionality */
    put16(out + 96, 0x0011);      /* transmitter mode, as a worn one reports */
    int64_t age_days = (now_of(e) - st->activated) / 86400;
    put16(out + 98, (uint16_t)(age_days < 365 ? 365 - age_days : 0));
    put16(out + 100, 300); /* sample interval, seconds */
    out[102] = 1;          /* sensor type */
    out[103] = (uint8_t)L;
    memcpy(out + 104, st->sensor_id, L);
    ev_put_time(out + 104 + L, st->inserted + st->clock_offset);
    int64_t sensor_days = (now_of(e) - st->inserted) / 86400;
    put16(out + 112 + L, (uint16_t)(sensor_days < 365 ? 365 - sensor_days : 0));
    memcpy(out + 114 + L, st->sensor_id, L); /* detected sensor id */
    out[114 + 2 * L] = st->battery;
    putstr(out + 115 + 2 * L, 16, FW_VERSION_LONG);
    ev_put_time(out + 131 + 2 * L, st->activated + st->clock_offset);
    putstr(out + 139 + 2 * L, 16, FW_OTHER);
    return 155 + 2 * L;
}

static size_t glucose_data(const ev_t *e, uint8_t *out)
{
    const ev_state_t *st = &e->st;
    const size_t L = EV_SENSOR_ID_LEN;
    const ev_rec_t *r = latest(e);
    memset(out, 0, 210 + L);
    out[0] = EV_RSP_READ;
    out[1] = EV_READ_GLUCOSE;
    ev_put_time(out + 2, ev_transmitter_time(st, now_of(e)));
    out[10] = 1; /* sensor type */
    out[11] = (uint8_t)L;
    memcpy(out + 12, st->sensor_id, L);
    if (r) {
        ev_put_time(out + 12 + L, r->t);
        put16(out + 20 + L, r->glucose);
    }
    put16(out + 22 + L, (uint16_t)(st->signal * 20));
    out[164 + L] = r ? r->trend : EV_TREND_FLAT;
    out[193 + L] = st->battery;
    return 210 + L;
}

static size_t signal_strength(const ev_t *e, uint8_t *out)
{
    const ev_state_t *st = &e->st;
    const size_t L = EV_SENSOR_ID_LEN;
    memset(out, 0, 19 + L);
    out[0] = EV_RSP_READ;
    out[1] = EV_READ_SIGNAL;
    out[2] = 1;
    out[3] = (uint8_t)L;
    memcpy(out + 4, st->sensor_id, L);
    ev_put_time(out + 4 + L, ev_transmitter_time(st, now_of(e)));
    put16(out + 12 + L, (uint16_t)(st->signal * 20));
    putf(out + 14 + L, (float)st->signal / 100.0f); /* EversenseKit shows coupling * 100 */
    return 19 + L;
}

static size_t calibration_info(const ev_t *e, uint8_t *out)
{
    const ev_state_t *st = &e->st;
    memset(out, 0, 42);
    out[0] = EV_RSP_READ;
    out[1] = EV_READ_CALIBRATION;
    out[2] = 3; /* phase: daily calibration */
    out[3] = 0; /* readiness: ready */
    int64_t last = st->last_cal_t ? (int64_t)st->last_cal_t : st->inserted + st->clock_offset;
    ev_put_time(out + 4, last + 7 * 86400);
    out[12] = 1; /* calibrations per day: 1 is "1 Weekly Calibration" */
    out[13] = (uint8_t)(st->calibrations > 255 ? 255 : st->calibrations);
    put16(out + 18, st->calibrations);
    ev_put_time(out + 20, st->inserted + st->clock_offset + 86400);
    put16(out + 28, 365);
    put16(out + 30, 24 * 60);
    if (st->last_cal_t) {
        ev_put_time(out + 34, st->last_cal_t);
    }
    return 42;
}

static size_t patient_settings(const ev_t *e, uint8_t *out)
{
    const ev_state_t *st = &e->st;
    char name[16];
    ev_name(st, name);
    memset(out, 0, 68);
    out[0] = EV_RSP_READ;
    out[1] = EV_READ_PATIENT;
    putstr(out + 2, 25, name);
    putstr(out + 27, 16, st->app_version);
    out[44] = st->dnd;
    put16(out + 45, st->ble_disconnect);
    put16(out + 47, st->low_target);
    put16(out + 49, st->high_target);
    out[51] = st->rate_fall_on;
    out[52] = st->rate_fall;
    out[53] = st->rate_rise_on;
    out[54] = st->rate_rise;
    out[55] = st->pred_low_on;
    out[56] = st->pred_low_time;
    out[57] = st->pred_high_on;
    out[58] = st->pred_high_time;
    out[59] = st->high_alarm_on;
    put16(out + 60, st->high_alarm);
    out[62] = st->high_repeat;
    put16(out + 63, st->low_alarm);
    out[65] = st->low_repeat;
    out[66] = 0x34; /* battery temperature thresholds, as a real one reports */
    out[67] = 0x44;
    return 68;
}

static size_t active_alerts(const ev_t *e, uint8_t *out)
{
    out[0] = EV_RSP_READ;
    out[1] = EV_READ_ALERTS;
    if (e->st.alarm == EV_NO_ALARM) {
        out[2] = 0;
        return 3;
    }
    out[2] = 1;
    out[3] = e->st.alarm;
    out[4] = 0; /* flag */
    out[5] = 1; /* priority */
    return 6;
}

static size_t log_range(const ev_t *e, uint8_t id, uint8_t type, uint8_t *out)
{
    out[0] = EV_RSP_READ;
    out[1] = id;
    out[2] = type;
    uint32_t from = 0, to = 0;
    if (type == EV_LOG_GLUCOSE && e->st.n_rec) {
        from = e->st.rec[0].rec;
        to = latest(e)->rec;
    }
    put32(out + 3, from);
    put32(out + 7, to);
    return 11;
}

static void glucose_record(const ev_t *e, const ev_rec_t *r, uint8_t out[EV_GLUCOSE_RECORD_LEN])
{
    const size_t L = EV_SENSOR_ID_LEN;
    memset(out, 0, EV_GLUCOSE_RECORD_LEN);
    put32(out, r->rec);
    ev_put_time(out + 4, r->t);
    memcpy(out + 12, e->st.sensor_id, L);
    put16(out + 12 + L, r->glucose);
    put16(out + 14 + L, (uint16_t)(e->st.signal * 20));
    out[18 + L] = r->trend;
}

static size_t log_values(const ev_t *e, uint8_t type, uint32_t from, uint32_t to, uint8_t *out, size_t cap)
{
    memset(out, 0, EV_LOG_HEADER_LEN);
    out[0] = EV_RSP_LOGS;
    out[1] = EV_READ_LOG_VALUES;
    out[6] = type;
    size_t n = EV_LOG_HEADER_LEN;
    uint32_t count = 0;
    if (type == EV_LOG_GLUCOSE) {
        for (uint16_t i = 0; i < e->st.n_rec; i++) {
            const ev_rec_t *r = &e->st.rec[i];
            if (r->rec < from || r->rec > to) {
                continue;
            }
            if (n + EV_GLUCOSE_RECORD_LEN > cap) {
                break;
            }
            glucose_record(e, r, out + n);
            n += EV_GLUCOSE_RECORD_LEN;
            count++;
        }
    }
    put32(out + 2, count);
    return n;
}

static size_t write_ack(uint8_t id, uint8_t *out)
{
    out[0] = EV_RSP_WRITE;
    out[1] = id;
    return 2;
}

static size_t write_setting(ev_t *e, const uint8_t *m, size_t n, uint8_t *out)
{
    ev_state_t *st = &e->st;
    uint8_t id = m[1];
    const uint8_t *v = m + 2;
    size_t vn = n - 2;
    switch (id) {
    case EV_WRITE_DATETIME:
        if (vn < 8) {
            return error_rsp(m, n, out);
        }
        st->clock_offset = ev_get_time(v) - now_of(e);
        logf_(e, "transmitter clock set: %+lld s from the board's", (long long)st->clock_offset);
        break;
    case EV_WRITE_CALIBRATION:
        if (vn < 18) {
            return error_rsp(m, n, out);
        }
        st->calibrations++;
        st->last_cal_t = (uint32_t)ev_get_time(v);
        st->last_cal = get16(v + 16);
        logf_(e, "calibration: %u mg/dL", (unsigned)st->last_cal);
        save(e);
        out[0] = EV_RSP_WRITE;
        out[1] = id;
        out[2] = 0; /* accepted */
        return 3;
    case EV_WRITE_APP_VERSION: {
        size_t k = 0;
        for (; k < vn && k < sizeof st->app_version - 1 && v[k]; k++) {
            st->app_version[k] = v[k] >= 0x20 && v[k] < 0x7f && v[k] != '"' && v[k] != '\\' ? (char)v[k] : '?';
        }
        st->app_version[k] = 0;
        break;
    }
    case EV_WRITE_VIBRATE: st->dnd = vn && v[0]; break;
    case EV_WRITE_BLE_DISCONNECT: if (vn >= 2) st->ble_disconnect = get16(v); break;
    case EV_WRITE_PRED_LOW_THRESHOLD: if (vn >= 2) st->low_target = get16(v); break;
    case EV_WRITE_PRED_HIGH_THRESHOLD: if (vn >= 2) st->high_target = get16(v); break;
    case EV_WRITE_RATE_FALL_ON: st->rate_fall_on = vn && v[0]; break;
    case EV_WRITE_RATE_FALL: if (vn) st->rate_fall = v[0]; break;
    case EV_WRITE_RATE_RISE_ON: st->rate_rise_on = vn && v[0]; break;
    case EV_WRITE_RATE_RISE: if (vn) st->rate_rise = v[0]; break;
    case EV_WRITE_PRED_LOW_ON: st->pred_low_on = vn && v[0]; break;
    case EV_WRITE_PRED_LOW_TIME: if (vn) st->pred_low_time = v[0]; break;
    case EV_WRITE_PRED_HIGH_ON: st->pred_high_on = vn && v[0]; break;
    case EV_WRITE_PRED_HIGH_TIME: if (vn) st->pred_high_time = v[0]; break;
    case EV_WRITE_HIGH_ALARM_ON: st->high_alarm_on = vn && v[0]; break;
    case EV_WRITE_HIGH_ALARM: if (vn >= 2) st->high_alarm = get16(v); break;
    case EV_WRITE_HIGH_REPEAT: if (vn) st->high_repeat = v[0]; break;
    case EV_WRITE_LOW_ALARM: if (vn >= 2) st->low_alarm = get16(v); break;
    case EV_WRITE_LOW_REPEAT: if (vn) st->low_repeat = v[0]; break;
    default:
        logf_(e, "write 0x%02x: unknown", id);
        return error_rsp(m, n, out);
    }
    save(e);
    return write_ack(id, out);
}

/* Not simulated yet: the ECDH on the app's ephemeral key, the session key and its AES-CCM. */
static bool key_exchange(ev_t *e, const uint8_t *start, size_t n, uint8_t *out, size_t *out_len)
{
    return false;
}

static size_t auth(ev_t *e, const uint8_t *m, size_t n, uint8_t *out)
{
    out[0] = EV_RSP_AUTH;
    out[1] = m[1];
    switch (m[1]) {
    case EV_AUTH_WHOAMI:
        memset(out + 2, 0, 32);
        memcpy(out + 2, e->st.serial, strlen(e->st.serial));
        dash_random(e->nonce, sizeof e->nonce);
        memcpy(out + 34, e->nonce, 8);
        out[42] = 0x01; /* flags, as a real one reports them */
        out[43] = 0x00;
        e->auth = EV_AUTH_ASKED_WHOAMI;
        logf_(e, "auth: who am I");
        return 44;
    case EV_AUTH_IDENTITY:
        e->auth = EV_AUTH_GOT_IDENTITY;
        logf_(e, "auth: identity (%u bytes), not checked", (unsigned)(n - 2));
        return 2;
    case EV_AUTH_START: {
        size_t k = 0;
        if (key_exchange(e, m + 2, n - 2, out + 2, &k)) {
            e->auth = EV_AUTH_SESSION;
            return 2 + k;
        }
        e->auth = EV_AUTH_STARTED;
        logf_(e, "auth: start, but the key exchange is not simulated: no session key");
        return 2;
    }
    default:
        return error_rsp(m, n, out);
    }
}

size_t ev_answer(ev_t *e, const uint8_t *m, size_t n, uint8_t *out, size_t cap)
{
    if (n < 2) {
        return error_rsp(m, n, out);
    }
    switch (m[0]) {
    case EV_CMD_AUTH:
        return auth(e, m, n, out);
    case EV_CMD_OPERATION:
        out[0] = EV_RSP_OPERATION;
        out[1] = m[1];
        return 2;
    case EV_CMD_WRITE:
        return write_setting(e, m, n, out);
    case EV_CMD_READ:
        break;
    default:
        return error_rsp(m, n, out);
    }
    switch (m[1]) {
    case EV_READ_PING:
        out[0] = EV_RSP_READ;
        out[1] = EV_READ_PING;
        return 2;
    case EV_READ_SENSOR_INFO:
        return sensor_info(e, out);
    case EV_READ_GLUCOSE:
        return glucose_data(e, out);
    case EV_READ_SIGNAL:
        return signal_strength(e, out);
    case EV_READ_CALIBRATION:
        return calibration_info(e, out);
    case EV_READ_PATIENT:
        return patient_settings(e, out);
    case EV_READ_ALERTS:
        return active_alerts(e, out);
    case EV_READ_LOG_RANGE:
    case EV_READ_LOG_RANGE_OLD:
        return n >= 3 ? log_range(e, m[1], m[2], out) : error_rsp(m, n, out);
    case EV_READ_LOG_VALUES:
        return n >= 11 ? log_values(e, m[2], get32(m + 3), get32(m + 7), out, cap) : error_rsp(m, n, out);
    default:
        logf_(e, "read 0x%02x: unknown", m[1]);
        return error_rsp(m, n, out);
    }
}

static void handle(ev_t *e, const uint8_t *m, size_t n)
{
    e->requests++;
    e->last_cmd[0] = n > 0 ? m[0] : 0;
    e->last_cmd[1] = n > 1 ? m[1] : 0;
    if (tx_busy(e)) {
        logf_(e, "a request before the last answer went out: that answer is cut short");
    }
    size_t k = ev_answer(e, m, n, e->tx, sizeof e->tx);
    queue(e, k, &e->tx_len, &e->tx_chunk, &e->tx_total);
}

/* ---- the E3 --------------------------------------------------------------------- */

/*
 * One request a write and one answer a notification, each ending in its CRC-16 (little-endian).
 * An answer's first byte is the command's | 0x80. Dates are UTC wall-clock fields: the date as
 * day | (month & 7) << 5, year - 2000 << 1 | month >= 8; the time as seconds / 2 | (minute & 7) << 5,
 * hour << 3 | minute >> 3 (BinaryOperations.swift).
 */

uint16_t ev_crc16(const uint8_t *p, size_t n)
{
    uint16_t crc = 0xffff;
    for (size_t i = 0; i < n; i++) {
        crc ^= (uint16_t)(p[i] << 8);
        for (int b = 0; b < 8; b++) {
            crc = crc & 0x8000 ? (uint16_t)(crc << 1 ^ 0x1021) : (uint16_t)(crc << 1);
        }
    }
    return crc;
}

static int64_t days_from_civil(int y, unsigned m, unsigned d)
{
    y -= m <= 2;
    int era = (y >= 0 ? y : y - 399) / 400;
    unsigned yoe = (unsigned)(y - era * 400);
    unsigned doy = (153 * (m + (m > 2 ? -3 : 9)) + 2) / 5 + d - 1;
    unsigned doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    return (int64_t)era * 146097 + (int64_t)doe - 719468;
}

static void civil_from_days(int64_t z, int *y, unsigned *m, unsigned *d)
{
    z += 719468;
    int64_t era = (z >= 0 ? z : z - 146096) / 146097;
    unsigned doe = (unsigned)(z - era * 146097);
    unsigned yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    unsigned doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    unsigned mp = (5 * doy + 2) / 153;
    *d = doy - (153 * mp + 2) / 5 + 1;
    *m = mp < 10 ? mp + 3 : mp - 9;
    *y = (int)(yoe + era * 400) + (*m <= 2);
}

static void put_hm(uint8_t *out, unsigned h, unsigned mi, unsigned s)
{
    out[0] = (uint8_t)((mi & 7) << 5 | s / 2);
    out[1] = (uint8_t)(h << 3 | mi >> 3);
}

void ev_e3_put_datetime(uint8_t out[4], int64_t unix_s)
{
    int64_t days = unix_s >= 0 ? unix_s / 86400 : (unix_s - 86399) / 86400;
    int64_t sec = unix_s - days * 86400;
    int y;
    unsigned m, d;
    civil_from_days(days, &y, &m, &d);
    out[0] = (uint8_t)((m & 7) << 5 | d);
    out[1] = (uint8_t)((y - 2000) << 1 | (m >= 8));
    put_hm(out + 2, (unsigned)(sec / 3600), (unsigned)(sec / 60 % 60), (unsigned)(sec % 60));
}

int64_t ev_e3_get_datetime(const uint8_t in[4])
{
    unsigned d = in[0] & 31, m = (unsigned)(in[0] >> 5) + (in[1] & 1 ? 8 : 0);
    int y = (in[1] >> 1) + 2000;
    unsigned h = in[3] >> 3, mi = (unsigned)((in[3] & 7) << 3 | in[2] >> 5), s = (in[2] & 31) * 2u;
    if (m < 1 || m > 12 || d < 1) {
        return 0;
    }
    return days_from_civil(y, m, d) * 86400 + h * 3600 + mi * 60 + s;
}

static size_t e3_seal(uint8_t *out, size_t n)
{
    uint16_t crc = ev_crc16(out, n);
    out[n] = (uint8_t)crc;
    out[n + 1] = (uint8_t)(crc >> 8);
    return n + 2;
}

static size_t e3_error(uint8_t cmd, uint16_t code, uint8_t *out)
{
    out[0] = EV_E3_ERROR;
    out[1] = cmd;
    out[2] = (uint8_t)code;
    out[3] = (uint8_t)(code >> 8);
    return e3_seal(out, 4);
}

static uint8_t e3_battery_level(uint8_t percent)
{
    static const uint8_t steps[] = {0, 5, 10, 25, 35, 45, 55, 65, 75, 85, 95, 100};
    uint8_t level = 0;
    for (uint8_t i = 0; i < sizeof steps; i++) {
        if (percent >= steps[i]) {
            level = i;
        }
    }
    return level;
}

static uint8_t e3_bool(bool on)
{
    return on ? EV_E3_ON : 0;
}

/* A register's value into v (little-endian); its width, 0 for one EversenseKit does not use. */
static size_t e3_reg_read(const ev_t *e, uint32_t addr, uint8_t *v)
{
    const ev_state_t *st = &e->st;
    int64_t inserted = st->inserted + st->clock_offset;
    int64_t last_cal = st->last_cal_t ? (int64_t)st->last_cal_t : inserted;
    uint8_t dt[4];
    switch (addr) {
    case EV_E3_REG_SW_VERSION: memcpy(v, E3_VERSION, 4); return 4;
    case EV_E3_REG_SW_VERSION_EXT: memcpy(v, E3_VERSION_EXT, 4); return 4;
    case EV_E3_REG_SENSOR_ID: memcpy(v, st->sensor_id, 4); return 4;
    case EV_E3_REG_MMA_FEATURES: v[0] = 0; return 1;
    case EV_E3_REG_BATTERY: v[0] = e3_battery_level(st->battery); return 1;
    case EV_E3_REG_CAL_READINESS: v[0] = E3_CAL_READY; return 1;
    case EV_E3_REG_CAL_PHASE: v[0] = E3_CAL_PHASE_DAILY; return 1;
    case EV_E3_REG_ONE_CAL_PHASE: v[0] = EV_E3_ON; return 1;
    case EV_E3_REG_CALS_IN_PHASE: put16(v, st->calibrations); return 2;
    case EV_E3_REG_SIGNAL_RAW: put16(v, (uint16_t)(st->signal * 10)); return 2;
    case EV_E3_REG_INSERTION_DATE: ev_e3_put_datetime(dt, inserted); memcpy(v, dt, 2); return 2;
    case EV_E3_REG_INSERTION_TIME: ev_e3_put_datetime(dt, inserted); memcpy(v, dt + 2, 2); return 2;
    case EV_E3_REG_LAST_CAL_DATE: ev_e3_put_datetime(dt, last_cal); memcpy(v, dt, 2); return 2;
    case EV_E3_REG_LAST_CAL_TIME: ev_e3_put_datetime(dt, last_cal); memcpy(v, dt + 2, 2); return 2;
    case EV_E3_REG_NEXT_CAL_DATE: ev_e3_put_datetime(dt, last_cal + 86400); memcpy(v, dt, 2); return 2;
    case EV_E3_REG_NEXT_CAL_TIME: ev_e3_put_datetime(dt, last_cal + 86400); memcpy(v, dt + 2, 2); return 2;
    case EV_E3_REG_BLE_DISCONNECT: put16(v, st->ble_disconnect); return 2;
    case EV_E3_REG_VIBRATE: v[0] = e3_bool(st->vibrate); return 1;
    case EV_E3_REG_LOW_TARGET: put16(v, st->low_target); return 2;
    case EV_E3_REG_HIGH_TARGET: put16(v, st->high_target); return 2;
    case EV_E3_REG_RATE_FALL: v[0] = st->rate_fall; return 1;
    case EV_E3_REG_RATE_RISE: v[0] = st->rate_rise; return 1;
    case EV_E3_REG_RATE_FALL_ON: v[0] = e3_bool(st->rate_fall_on); return 1;
    case EV_E3_REG_RATE_RISE_ON: v[0] = e3_bool(st->rate_rise_on); return 1;
    case EV_E3_REG_PRED_FALL_TIME: v[0] = st->pred_low_time; return 1;
    case EV_E3_REG_PRED_RISE_TIME: v[0] = st->pred_high_time; return 1;
    case EV_E3_REG_PRED_LOW_ON: v[0] = e3_bool(st->pred_low_on); return 1;
    case EV_E3_REG_PRED_HIGH_ON: v[0] = e3_bool(st->pred_high_on); return 1;
    case EV_E3_REG_HIGH_ALARM_ON: v[0] = e3_bool(st->high_alarm_on); return 1;
    case EV_E3_REG_HIGH_ALARM: put16(v, st->high_alarm); return 2;
    case EV_E3_REG_LOW_ALARM: put16(v, st->low_alarm); return 2;
    case EV_E3_REG_LOW_REPEAT_DAY:
    case EV_E3_REG_LOW_REPEAT_NIGHT: v[0] = st->low_repeat; return 1;
    case EV_E3_REG_HIGH_REPEAT_DAY:
    case EV_E3_REG_HIGH_REPEAT_NIGHT: v[0] = st->high_repeat; return 1;
    default: return 0;
    }
}

static bool e3_reg_write(ev_t *e, uint32_t addr, const uint8_t *v, size_t n)
{
    ev_state_t *st = &e->st;
    bool on = v[0] == EV_E3_ON;
    if (n == 4 && addr == EV_E3_REG_APP_VERSION) {
        snprintf(st->app_version, sizeof st->app_version, "%u.%u.%u", v[3], v[2], (unsigned)get16(v));
        return true;
    }
    if (n == 2) {
        uint16_t w = get16(v);
        switch (addr) {
        case EV_E3_REG_BLE_DISCONNECT: st->ble_disconnect = w; return true;
        case EV_E3_REG_LOW_TARGET: st->low_target = w; return true;
        case EV_E3_REG_HIGH_TARGET: st->high_target = w; return true;
        case EV_E3_REG_HIGH_ALARM: st->high_alarm = w; return true;
        case EV_E3_REG_LOW_ALARM: st->low_alarm = w; return true;
        default: return false;
        }
    }
    if (n != 1) {
        return false;
    }
    switch (addr) {
    case EV_E3_REG_VIBRATE: st->vibrate = on; return true;
    case EV_E3_REG_RATE_FALL: st->rate_fall = v[0]; return true;
    case EV_E3_REG_RATE_RISE: st->rate_rise = v[0]; return true;
    case EV_E3_REG_RATE_FALL_ON: st->rate_fall_on = on; return true;
    case EV_E3_REG_RATE_RISE_ON: st->rate_rise_on = on; return true;
    case EV_E3_REG_PRED_FALL_TIME: st->pred_low_time = v[0]; return true;
    case EV_E3_REG_PRED_RISE_TIME: st->pred_high_time = v[0]; return true;
    case EV_E3_REG_PRED_LOW_ON: st->pred_low_on = on; return true;
    case EV_E3_REG_PRED_HIGH_ON: st->pred_high_on = on; return true;
    case EV_E3_REG_HIGH_ALARM_ON: st->high_alarm_on = on; return true;
    case EV_E3_REG_LOW_REPEAT_DAY:
    case EV_E3_REG_LOW_REPEAT_NIGHT: st->low_repeat = v[0]; return true;
    case EV_E3_REG_HIGH_REPEAT_DAY:
    case EV_E3_REG_HIGH_REPEAT_NIGHT: st->high_repeat = v[0]; return true;
    default: return false;
    }
}

static const ev_rec_t *e3_record(const ev_t *e, uint32_t rec)
{
    const ev_state_t *st = &e->st;
    if (!st->n_rec || rec < st->rec[0].rec || rec > st->rec[st->n_rec - 1].rec) {
        return NULL;
    }
    return &st->rec[rec - st->rec[0].rec];
}

static void put24(uint8_t *p, uint32_t v)
{
    p[0] = (uint8_t)v;
    p[1] = (uint8_t)(v >> 8);
    p[2] = (uint8_t)(v >> 16);
}

static uint32_t get24(const uint8_t *p)
{
    return (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16;
}

size_t ev_e3_answer(ev_t *e, const uint8_t *m, size_t n, uint8_t *out, size_t cap)
{
    ev_state_t *st = &e->st;
    uint8_t cmd = n ? m[0] : 0;
    if (n < 3) {
        return e3_error(cmd, EV_E3_ERR_INVALID_LENGTH, out);
    }
    if (ev_crc16(m, n - 2) != get16(m + n - 2)) {
        logf_(e, "E3 command 0x%02x: bad CRC", cmd);
        return e3_error(cmd, EV_E3_ERR_INVALID_CRC, out);
    }
    n -= 2;
    const uint8_t *a = m + 1;
    size_t an = n - 1;
    memset(out, 0, cap < 24 ? cap : 24);
    out[0] = (uint8_t)(cmd | 0x80);
    const ev_rec_t *r = latest(e);
    switch (cmd) {
    case EV_E3_PING:
        put32(out + 1, (uint32_t)strtoul(st->serial, NULL, 10));
        return e3_seal(out, 5);
    case EV_E3_SAVE_BONDING:
    case EV_E3_ENTER_DIAG:
    case EV_E3_EXIT_DIAG:
        return e3_seal(out, 1);
    case EV_E3_GET_DATETIME: {
        int32_t tz = st->tz_offset < 0 ? -st->tz_offset : st->tz_offset;
        ev_e3_put_datetime(out + 1, ev_transmitter_time(st, now_of(e)));
        put_hm(out + 5, (unsigned)(tz / 3600), (unsigned)(tz / 60 % 60), 0);
        out[7] = st->tz_offset < 0 ? 0xff : 0;
        return e3_seal(out, 8);
    }
    case EV_E3_SET_DATETIME: {
        if (an < 7) {
            return e3_error(cmd, EV_E3_ERR_INVALID_LENGTH, out);
        }
        int32_t off = (a[5] >> 3) * 3600 + ((a[5] & 7) << 3 | a[4] >> 5) * 60;
        st->tz_offset = a[6] ? -off : off;
        st->clock_offset = ev_e3_get_datetime(a) - now_of(e);
        logf_(e, "transmitter clock set: %+lld s from the board's, zone %+d min", (long long)st->clock_offset,
              (int)(st->tz_offset / 60));
        save(e);
        return e3_seal(out, 1);
    }
    case EV_E3_CURRENT_GLUCOSE:
        if (r) {
            put24(out + 1, r->rec);
            ev_e3_put_datetime(out + 4, r->t);
            put16(out + 9, r->glucose);
            out[13] = r->trend;
        }
        return e3_seal(out, 14);
    case EV_E3_GLUCOSE_RANGE:
        put24(out + 1, st->n_rec ? st->rec[0].rec : 0);
        put24(out + 4, r ? r->rec : 0);
        return e3_seal(out, 7);
    case EV_E3_BG_RANGE:
        return e3_seal(out, 5);
    case EV_E3_GLUCOSE_LOG: {
        const ev_rec_t *g = an >= 3 ? e3_record(e, get24(a)) : NULL;
        if (!g) {
            return e3_error(cmd, EV_E3_ERR_INVALID_LENGTH, out);
        }
        put24(out + 1, g->rec);
        ev_e3_put_datetime(out + 4, g->t);
        put16(out + 8, g->glucose);
        return e3_seal(out, 10);
    }
    case EV_E3_ALERTS_STATUS:
        return e3_seal(out, 14); /* 13 status flag bytes, none set */
    case EV_E3_CALIBRATE:
        if (an < 10) {
            return e3_error(cmd, EV_E3_ERR_INVALID_LENGTH, out);
        }
        st->calibrations++;
        st->last_cal_t = (uint32_t)ev_e3_get_datetime(a);
        st->last_cal = get16(a + 8);
        logf_(e, "calibration: %u mg/dL", (unsigned)st->last_cal);
        save(e);
        return e3_seal(out, 1);
    case EV_E3_READ_1:
    case EV_E3_READ_2:
    case EV_E3_READ_4: {
        size_t want = cmd == EV_E3_READ_1 ? 1 : cmd == EV_E3_READ_2 ? 2 : 4;
        uint8_t v[4];
        if (an < 3 || e3_reg_read(e, get24(a), v) != want) {
            logf_(e, "E3 read of register 0x%04x: unknown", an >= 3 ? (unsigned)get24(a) : 0);
            return e3_error(cmd, EV_E3_ERR_INVALID_COMMAND, out);
        }
        memcpy(out + 1, a, 3);
        memcpy(out + 4, v, want);
        return e3_seal(out, 4 + want);
    }
    case EV_E3_WRITE_1:
    case EV_E3_WRITE_2:
    case EV_E3_WRITE_4: {
        size_t want = cmd == EV_E3_WRITE_1 ? 1 : cmd == EV_E3_WRITE_2 ? 2 : 4;
        if (an < 3 + want || !e3_reg_write(e, get24(a), a + 3, want)) {
            logf_(e, "E3 write of register 0x%04x: unknown", an >= 3 ? (unsigned)get24(a) : 0);
            return e3_error(cmd, EV_E3_ERR_INVALID_COMMAND, out);
        }
        save(e);
        memcpy(out + 1, a, 3);
        return e3_seal(out, 4);
    }
    default:
        logf_(e, "E3 command 0x%02x: unknown", cmd);
        return e3_error(cmd, EV_E3_ERR_INVALID_COMMAND, out);
    }
}

static void e3_on_write(ev_t *e, const uint8_t *p, size_t n)
{
    e->requests++;
    e->last_cmd[0] = p[0];
    e->last_cmd[1] = n > 4 && (p[0] >= EV_E3_READ_1 && p[0] <= EV_E3_WRITE_4) ? p[2] : 0;
    if (tx_busy(e)) {
        logf_(e, "a request before the last answer went out: that answer is dropped");
    }
    size_t k = ev_e3_answer(e, p, n, e->tx, sizeof e->tx);
    queue(e, k, &e->tx_len, &e->tx_chunk, &e->tx_total);
}

static size_t e3_keepalive(uint8_t *out)
{
    out[0] = EV_E3_KEEPALIVE_ID;
    return e3_seal(out, 1);
}

/* ---- pushes ------------------------------------------------------------------- */

static size_t keepalive(const ev_t *e, uint8_t *out)
{
    const ev_rec_t *r = latest(e);
    out[0] = EV_RSP_NOTIFICATION;
    out[1] = EV_PUSH_KEEPALIVE;
    ev_put_time(out + 2, ev_transmitter_time(&e->st, now_of(e)));
    out[10] = e->st.battery;
    ev_put_time(out + 11, r ? (int64_t)r->t : UNIX_2000);
    return 19;
}

static size_t alarm_push(const ev_t *e, uint8_t *out)
{
    memset(out, 0, 28);
    out[0] = EV_RSP_NOTIFICATION;
    out[1] = EV_PUSH_ALARM;
    out[2] = e->st.alarm;
    ev_put_time(out + 4, ev_transmitter_time(&e->st, now_of(e)));
    return 28;
}

static bool may_push(const ev_t *e)
{
    return e->connected && e->notify && (e->st.model == EV_MODEL_E3 || e->auth == EV_AUTH_SESSION);
}

/* ---- the radio ---------------------------------------------------------------- */

static void advertise(ev_t *e, bool on)
{
    if (on == e->advertising) {
        return;
    }
    e->advertising = on;
    char name[16];
    ev_name(&e->st, name);
    e->io->advertise(e->io->ctx, on, name, e->st.addr);
}

void ev_init(ev_t *e, const ev_state_t *st, const ev_io_t *io, bool on)
{
    memset(e, 0, sizeof *e);
    e->st = *st;
    e->io = io;
    e->on = on;
    e->mtu = 23;
}

void ev_tick(ev_t *e)
{
    if (!e->on) {
        advertise(e, false);
        return;
    }
    advertise(e, !e->connected && !e->signal_loss);
    int64_t now = now_of(e);
    if (may_push(e) && now - e->last_keepalive >= EV_KEEPALIVE_EVERY) {
        e->keepalive_due = true;
    }
}

void ev_service(ev_t *e)
{
    if (!e->connected) {
        return;
    }
    if (e->rx_len && ++e->rx_quiet >= RX_QUIET) {
        rx_try(e, true);
    }
    if (!tx_busy(e) && !px_busy(e) && may_push(e)) {
        bool e3 = e->st.model == EV_MODEL_E3;
        if (e->alarm_due && !e3) {
            e->alarm_due = false;
            queue(e, alarm_push(e, e->px), &e->px_len, &e->px_chunk, &e->px_total);
        } else if (e->keepalive_due) {
            e->keepalive_due = false;
            e->last_keepalive = now_of(e);
            queue(e, e3 ? e3_keepalive(e->px) : keepalive(e, e->px), &e->px_len, &e->px_chunk, &e->px_total);
        }
    }
    if (!e->notify) {
        return;
    }
    uint8_t chunk[EV_MTU_MAX];
    uint16_t mtu = mtu_of(e);
    for (int b = 0; b < BURST && (px_busy(e) || tx_busy(e)); b++) {
        bool push = px_busy(e);
        if (e->st.model == EV_MODEL_E3) {
            /* One notification a message: EversenseKit takes each E3 notification as a whole answer. */
            if (push) {
                e->px_chunk = e->px_total;
                send_(e, e->px, e->px_len);
            } else {
                e->tx_chunk = e->tx_total;
                send_(e, e->tx, e->tx_len);
            }
            continue;
        }
        size_t k = push ? ev_chunk(e->px, e->px_len, mtu, e->px_chunk++, chunk)
                        : ev_chunk(e->tx, e->tx_len, mtu, e->tx_chunk++, chunk);
        send_(e, chunk, k);
    }
    if (!tx_busy(e)) {
        e->tx_len = 0;
    }
    if (!px_busy(e)) {
        e->px_len = 0;
    }
}

void ev_on_connect(ev_t *e)
{
    e->connected = true;
    e->advertising = false; /* a connection ends the advertising */
    e->notify = false;
    e->mtu = 23;
    e->auth = EV_AUTH_NONE;
    e->tx_len = e->px_len = 0;
    e->keepalive_due = e->alarm_due = false;
    rx_reset(e);
    logf_(e, "phone connected");
}

void ev_on_disconnect(ev_t *e)
{
    if (!e->connected) {
        return;
    }
    e->connected = false;
    e->notify = false;
    e->tx_len = e->px_len = 0;
    rx_reset(e);
    logf_(e, "phone disconnected");
    ev_tick(e);
}

void ev_on_mtu(ev_t *e, uint16_t mtu)
{
    e->mtu = mtu;
}

void ev_on_subscribe(ev_t *e, bool on)
{
    e->notify = on;
    logf_(e, "notifications %s", on ? "on" : "off");
}

/* ---- readings ------------------------------------------------------------------ */

static uint8_t trend_of(int prev, int now)
{
    int d = now - prev; /* over 5 minutes */
    if (d <= -10) {
        return EV_TREND_DOWN_FAST;
    }
    if (d <= -5) {
        return EV_TREND_DOWN;
    }
    if (d < 5) {
        return EV_TREND_FLAT;
    }
    if (d < 10) {
        return EV_TREND_UP;
    }
    return EV_TREND_UP_FAST;
}

static void store(ev_state_t *st, const ev_rec_t *r)
{
    if (st->n_rec == EV_STORE) {
        memmove(st->rec, st->rec + 1, (EV_STORE - 1) * sizeof st->rec[0]);
        st->n_rec--;
    }
    st->rec[st->n_rec++] = *r;
}

void ev_add_reading(ev_t *e, uint16_t glucose)
{
    if (!e->on) {
        return;
    }
    ev_state_t *st = &e->st;
    const ev_rec_t *prev = latest(e);
    ev_rec_t r = {
        .rec = ++st->last_rec,
        .t = (uint32_t)ev_transmitter_time(st, now_of(e)),
        .glucose = glucose,
        .trend = prev ? trend_of(prev->glucose, glucose) : EV_TREND_FLAT,
    };
    store(st, &r);
    save(e);
    if (may_push(e)) {
        e->keepalive_due = true;
    }
}

/* ---- the panel ------------------------------------------------------------------- */

void ev_new_sensor(ev_t *e, ev_model_t model, const char *serial)
{
    if (e->connected) {
        e->io->disconnect(e->io->ctx);
    }
    advertise(e, false);
    ev_state_t fresh;
    ev_state_fresh(&fresh, model, serial, now_of(e));
    e->st = fresh;
    save(e);
    char name[16];
    ev_name(&e->st, name);
    logf_(e, "new Eversense %s transmitter %s (%s)", model == EV_MODEL_E3 ? "E3" : "365", e->st.serial, name);
}

void ev_set_on(ev_t *e, bool on)
{
    e->on = on;
    if (!on && e->connected) {
        e->io->disconnect(e->io->ctx);
    }
    ev_tick(e);
}

void ev_set_signal_loss(ev_t *e, bool on)
{
    e->signal_loss = on;
    if (on && e->connected) {
        e->io->disconnect(e->io->ctx);
    }
    ev_tick(e);
}

void ev_set_battery(ev_t *e, uint8_t percent)
{
    e->st.battery = percent > 100 ? 100 : percent;
    save(e);
}

void ev_set_signal(ev_t *e, uint8_t percent)
{
    e->st.signal = percent > 100 ? 100 : percent;
    save(e);
}

void ev_set_alarm(ev_t *e, uint8_t code)
{
    e->st.alarm = code;
    save(e);
    if (code != EV_NO_ALARM && e->st.model != EV_MODEL_E3) {
        e->alarm_due = true;
        logf_(e, "alarm %u raised", code);
    }
}

size_t ev_status_json(const ev_t *e, char *out, size_t cap)
{
    static const char *const auths[] = {"none", "whoAmI", "identity", "started", "session"};
    const ev_state_t *st = &e->st;
    char name[16];
    ev_name(st, name);
    const ev_rec_t *r = latest(e);
    int n = snprintf(out, cap,
                     "{\"model\":\"%s\",\"serial\":\"%s\",\"name\":\"%s\",\"connected\":%s,\"notify\":%s,\"mtu\":%u,"
                     "\"advertising\":%s,\"auth\":\"%s\",\"keyExchange\":false,\"requests\":%u,"
                     "\"lastCommand\":\"%02x %02x\",\"stored\":%u,\"firstRecord\":%u,\"lastRecord\":%u,"
                     "\"lastRecordT\":%u,\"battery\":%u,\"signal\":%u,\"alarm\":%d,\"clockOffset\":%lld,"
                     "\"appVersion\":\"%s\",\"calibrations\":%u,\"lastCalibration\":%u,\"lastCalibrationT\":%u,"
                     "\"activated\":%lld}",
                     st->model == EV_MODEL_E3 ? "E3" : "365", st->serial, name, e->connected ? "true" : "false", e->notify ? "true" : "false",
                     (unsigned)e->mtu, e->advertising ? "true" : "false", auths[e->auth], (unsigned)e->requests,
                     e->last_cmd[0], e->last_cmd[1], (unsigned)st->n_rec, st->n_rec ? (unsigned)st->rec[0].rec : 0,
                     r ? (unsigned)r->rec : 0, r ? (unsigned)r->t : 0, st->battery, st->signal,
                     st->alarm == EV_NO_ALARM ? -1 : st->alarm, (long long)st->clock_offset, st->app_version,
                     st->calibrations, st->last_cal, (unsigned)st->last_cal_t, (long long)st->activated);
    return n < 0 || (size_t)n >= cap ? 0 : (size_t)n;
}
