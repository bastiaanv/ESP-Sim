/*
 * A simulated Senseonics Eversense 365 or E3 transmitter, as EversenseKit sees one.
 *
 * TEST EQUIPMENT ONLY: the glucose readings are made up. Never let an app
 * that controls a real pump or pod read them. Not medical advice.
 *
 * The protocols follow EversenseKit. The 365's AuthenticateV2 key exchange is
 * not simulated: its link stays plaintext. The E3 has no encryption.
 *
 * "Eversense" is a trademark of Senseonics, Inc. This is an independent tool,
 * not made or endorsed by Senseonics.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

/* Service c3230001-9308-47ae-ac12-3d030892a211, with the model's two characteristics:
 * 365: c3230002 (the app writes), c3230003 (notified).
 * E3: 6eb0f021-a7ba-7e7d-66c9-6d813f01d273 (the app writes), 6eb0f024-bd60-7aaa-25a7-0029573f4f23 (notified). */
typedef enum {
    EV_CHR_REQUEST = 0,
    EV_CHR_RESPONSE,
    EV_CHR_COUNT,
} ev_chr_t;

typedef enum {
    EV_MODEL_365 = 0,
    EV_MODEL_E3 = 1,
} ev_model_t;

#define EV_SERIAL_LEN 7
#define EV_SENSOR_ID_LEN 10
#define EV_STORE 144
#define EV_STATE_VERSION 2
#define EV_GLUCOSE_RECORD_LEN 193
#define EV_LOG_HEADER_LEN 7
#define EV_LOG_MAX_RECORDS 21 /* EversenseKit asks for at most 20 pages back: from..to is 21 records */
#define EV_MSG_MAX (EV_LOG_HEADER_LEN + EV_LOG_MAX_RECORDS * EV_GLUCOSE_RECORD_LEN)
#define EV_RX_MAX 1024
#define EV_MTU_MAX 517
#define EV_KEEPALIVE_EVERY 60
#define EV_SESSION (365 * 86400)
#define EV_E3_SESSION (180 * 86400)
#define EV_E3_KEEPALIVE_ID 0x50

/* E3 command ids; the answer's id is the command's | 0x80 */
#define EV_E3_PING 0x01
#define EV_E3_SET_DATETIME 0x07
#define EV_E3_CURRENT_GLUCOSE 0x08
#define EV_E3_GLUCOSE_RANGE 0x0e
#define EV_E3_ALERTS_STATUS 0x10
#define EV_E3_BG_RANGE 0x17
#define EV_E3_GET_DATETIME 0x19
#define EV_E3_READ_1 0x2a
#define EV_E3_WRITE_1 0x2b
#define EV_E3_READ_2 0x2c
#define EV_E3_WRITE_2 0x2d
#define EV_E3_READ_4 0x2e
#define EV_E3_WRITE_4 0x2f
#define EV_E3_CALIBRATE 0x3c
#define EV_E3_SAVE_BONDING 0x69
#define EV_E3_GLUCOSE_LOG 0x70
#define EV_E3_ENTER_DIAG 0x76
#define EV_E3_EXIT_DIAG 0x77
#define EV_E3_ERROR 0x80
#define EV_E3_ERR_INVALID_COMMAND 3
#define EV_E3_ERR_INVALID_CRC 4
#define EV_E3_ERR_INVALID_LENGTH 5
#define EV_E3_ON 0x55 /* the E3's "true" in a one-byte register */

/* E3 flash registers EversenseKit reads or writes (FlashMemory in its CommandOperations.swift) */
#define EV_E3_REG_SW_VERSION 0x000a
#define EV_E3_REG_SW_VERSION_EXT 0x00a2
#define EV_E3_REG_MMA_FEATURES 0x0137
#define EV_E3_REG_BATTERY 0x0406
#define EV_E3_REG_CAL_READINESS 0x040a
#define EV_E3_REG_NEXT_CAL_DATE 0x0470
#define EV_E3_REG_NEXT_CAL_TIME 0x0472
#define EV_E3_REG_ONE_CAL_PHASE 0x0496
#define EV_E3_REG_SIGNAL_RAW 0x049d
#define EV_E3_REG_SENSOR_ID 0x088c
#define EV_E3_REG_INSERTION_DATE 0x0890
#define EV_E3_REG_INSERTION_TIME 0x0892
#define EV_E3_REG_CAL_PHASE 0x089c
#define EV_E3_REG_CALS_IN_PHASE 0x08a1
#define EV_E3_REG_LAST_CAL_DATE 0x08a3
#define EV_E3_REG_LAST_CAL_TIME 0x08a5
#define EV_E3_REG_BLE_DISCONNECT 0x08b2
#define EV_E3_REG_VIBRATE 0x0902
#define EV_E3_REG_APP_VERSION 0x0b4b
#define EV_E3_REG_RATE_FALL 0x1011
#define EV_E3_REG_RATE_RISE 0x1012
#define EV_E3_REG_PRED_FALL_TIME 0x1021
#define EV_E3_REG_PRED_RISE_TIME 0x1022
#define EV_E3_REG_RATE_FALL_ON 0x1025
#define EV_E3_REG_RATE_RISE_ON 0x1026
#define EV_E3_REG_PRED_LOW_ON 0x1027
#define EV_E3_REG_PRED_HIGH_ON 0x1028
#define EV_E3_REG_HIGH_ALARM_ON 0x1029
#define EV_E3_REG_LOW_REPEAT_DAY 0x1032
#define EV_E3_REG_HIGH_REPEAT_DAY 0x1033
#define EV_E3_REG_LOW_TARGET 0x1102
#define EV_E3_REG_HIGH_TARGET 0x1104
#define EV_E3_REG_LOW_ALARM 0x110a
#define EV_E3_REG_HIGH_ALARM 0x110c
#define EV_E3_REG_LOW_REPEAT_NIGHT 0x110e
#define EV_E3_REG_HIGH_REPEAT_NIGHT 0x110f

/* Packet types (first byte) */
#define EV_CMD_OPERATION 0x01
#define EV_CMD_READ 0x02
#define EV_CMD_WRITE 0x03
#define EV_CMD_AUTH 0x09
#define EV_RSP_AUTH 0x0b
#define EV_RSP_OPERATION 0x41
#define EV_RSP_READ 0x42
#define EV_RSP_WRITE 0x43
#define EV_RSP_NOTIFICATION 0x44
#define EV_RSP_LOGS 0x62
#define EV_RSP_ERROR 0xff

/* Read ids (second byte of a read) */
#define EV_READ_PING 0x01
#define EV_READ_LOG_RANGE_OLD 0x09
#define EV_READ_SIGNAL 0x1b
#define EV_READ_CALIBRATION 0x1d
#define EV_READ_GLUCOSE 0x1f
#define EV_READ_SENSOR_INFO 0x20
#define EV_READ_PATIENT 0x21
#define EV_READ_ALERTS 0x22
#define EV_READ_LOG_RANGE 0x38
#define EV_READ_LOG_VALUES 0x3a

/* Write ids */
#define EV_WRITE_DATETIME 0x01
#define EV_WRITE_CALIBRATION 0x0c
#define EV_WRITE_APP_VERSION 0x0e
#define EV_WRITE_VIBRATE 0x10
#define EV_WRITE_BLE_DISCONNECT 0x11
#define EV_WRITE_PRED_LOW_THRESHOLD 0x12
#define EV_WRITE_PRED_HIGH_THRESHOLD 0x13
#define EV_WRITE_RATE_FALL_ON 0x14
#define EV_WRITE_RATE_FALL 0x15
#define EV_WRITE_RATE_RISE_ON 0x16
#define EV_WRITE_RATE_RISE 0x17
#define EV_WRITE_PRED_LOW_ON 0x18
#define EV_WRITE_PRED_LOW_TIME 0x19
#define EV_WRITE_PRED_HIGH_ON 0x1a
#define EV_WRITE_PRED_HIGH_TIME 0x1b
#define EV_WRITE_HIGH_ALARM_ON 0x1c
#define EV_WRITE_HIGH_ALARM 0x1d
#define EV_WRITE_HIGH_REPEAT 0x1e
#define EV_WRITE_LOW_ALARM 0x1f
#define EV_WRITE_LOW_REPEAT 0x20

/* AuthenticateV2 steps */
#define EV_AUTH_WHOAMI 0x01
#define EV_AUTH_IDENTITY 0x02
#define EV_AUTH_START 0x03

/* Pushes (second byte of a 0x44 notification) */
#define EV_PUSH_KEEPALIVE 0x02
#define EV_PUSH_ALARM 0x03

/* Log types */
#define EV_LOG_ALERTS 0
#define EV_LOG_BATTERY 3
#define EV_LOG_CALIBRATIONS 6
#define EV_LOG_RAW_GLUCOSE 8
#define EV_LOG_GLUCOSE 13

/* Trend directions, as EversenseKit maps them */
#define EV_TREND_DOWN_FAST 1
#define EV_TREND_DOWN 2
#define EV_TREND_FLAT 4
#define EV_TREND_UP 8
#define EV_TREND_UP_FAST 16

#define EV_NO_ALARM 0xff

typedef struct {
    uint32_t rec;
    uint32_t t; /* the transmitter's clock, Unix seconds */
    uint16_t glucose;
    uint8_t trend;
} ev_rec_t;

typedef struct {
    uint8_t version;
    uint8_t model; /* ev_model_t */
    char serial[EV_SERIAL_LEN + 1]; /* E3: digits only (EversenseKit reads it as a number) */
    uint8_t addr[6];
    uint8_t sensor_id[EV_SENSOR_ID_LEN];
    int64_t activated;
    int64_t inserted;
    int64_t clock_offset; /* transmitter clock = now + clock_offset */
    int32_t tz_offset;    /* E3: the zone the app last set, seconds east of UTC */
    uint8_t battery;      /* percent */
    uint8_t signal;       /* percent */
    uint8_t alarm;        /* the one active alarm (EversenseKit's Alarm code), EV_NO_ALARM none */
    char app_version[17];
    bool dnd;
    bool vibrate; /* E3 */
    uint16_t ble_disconnect; /* seconds */
    uint16_t low_target, high_target;
    bool rate_fall_on, rate_rise_on;
    uint8_t rate_fall, rate_rise; /* tenths of mg/dL a minute */
    bool pred_low_on, pred_high_on;
    uint8_t pred_low_time, pred_high_time; /* minutes */
    bool high_alarm_on;
    uint16_t high_alarm, low_alarm;
    uint8_t high_repeat, low_repeat; /* minutes */
    uint16_t calibrations;
    uint32_t last_cal_t;
    uint16_t last_cal;
    uint16_t n_rec;
    ev_rec_t rec[EV_STORE]; /* oldest first */
    uint32_t last_rec;
} ev_state_t;

typedef struct {
    void *ctx;
    void (*send)(void *ctx, const uint8_t *p, size_t n); /* a notification on EV_CHR_RESPONSE */
    void (*disconnect)(void *ctx);
    void (*advertise)(void *ctx, bool on, const char *name, const uint8_t addr[6]);
    int64_t (*now)(void *ctx);
    void (*save)(void *ctx, const ev_state_t *st);
    void (*log)(void *ctx, const char *msg);
    void (*debug)(void *ctx, const char *msg); /* each write and notification; NULL: not logged */
} ev_io_t;

typedef enum {
    EV_AUTH_NONE = 0,
    EV_AUTH_ASKED_WHOAMI,
    EV_AUTH_GOT_IDENTITY,
    EV_AUTH_STARTED, /* AuthStart seen, the key exchange not done */
    EV_AUTH_SESSION,
} ev_auth_t;

typedef struct {
    ev_state_t st;
    const ev_io_t *io;
    bool on;
    bool signal_loss;
    bool advertising;
    bool connected;
    bool notify;
    uint16_t mtu;
    ev_auth_t auth;
    uint8_t nonce[8];
    /* Incoming: the written bytes of one framed message, and where each write ended. */
    uint8_t rx[EV_RX_MAX];
    size_t rx_len;
    uint8_t rx_writes;
    uint16_t rx_ends[32];
    uint8_t rx_quiet;
    /* Outgoing, framed as they are sent: an answer, and a push (sent between answers). */
    uint8_t tx[EV_MSG_MAX];
    size_t tx_len;
    uint8_t tx_chunk, tx_total;
    uint8_t px[32];
    size_t px_len;
    uint8_t px_chunk, px_total;
    bool keepalive_due;
    bool alarm_due;
    int64_t last_keepalive;
    uint32_t requests;
    uint8_t last_cmd[2];
} ev_t;

/* serial NULL: a made-up one ("SIM" + 4 digits; E3: "9" + 6 digits). */
void ev_state_fresh(ev_state_t *st, ev_model_t model, const char *serial, int64_t now);
bool ev_valid_serial(ev_model_t model, const char *serial);
/* "D" + the serial, as the transmitter name it reports. */
void ev_name(const ev_state_t *st, char out[16]);

void ev_init(ev_t *e, const ev_state_t *st, const ev_io_t *io, bool on);
void ev_tick(ev_t *e);    /* about once a second */
void ev_service(ev_t *e); /* often (every 100 ms): sends queued chunks */
void ev_add_reading(ev_t *e, uint16_t glucose);

void ev_on_connect(ev_t *e);
void ev_on_disconnect(ev_t *e);
void ev_on_mtu(ev_t *e, uint16_t mtu);
void ev_on_subscribe(ev_t *e, bool on);
void ev_on_write(ev_t *e, const uint8_t *p, size_t n);

void ev_new_sensor(ev_t *e, ev_model_t model, const char *serial);
void ev_set_on(ev_t *e, bool on);
void ev_set_signal_loss(ev_t *e, bool on);
void ev_set_battery(ev_t *e, uint8_t percent);
void ev_set_signal(ev_t *e, uint8_t percent);
/* EV_NO_ALARM clears it; else it is pushed (0x44 0x03) and listed as active. */
void ev_set_alarm(ev_t *e, uint8_t code);
size_t ev_status_json(const ev_t *e, char *out, size_t cap);

/* ---- exposed for tests ------------------------------------------------------ */

/* (t - 2000-01-01) * 1024, 8 bytes little-endian. */
void ev_put_time(uint8_t out[8], int64_t unix_s);
int64_t ev_get_time(const uint8_t in[8]);
/* The framing of an outgoing message: chunk i (0-based) of it into out. */
uint8_t ev_chunk_count(size_t len, uint16_t mtu);
size_t ev_chunk(const uint8_t *msg, size_t len, uint16_t mtu, uint8_t i, uint8_t *out);
/* The answer to one plaintext request message (365). */
size_t ev_answer(ev_t *e, const uint8_t *req, size_t n, uint8_t *out, size_t cap);
/* The answer to one E3 request, CRC included. */
size_t ev_e3_answer(ev_t *e, const uint8_t *req, size_t n, uint8_t *out, size_t cap);
/* CRC-16/CCITT-FALSE (0x1021, init 0xFFFF), appended little-endian on the E3. */
uint16_t ev_crc16(const uint8_t *p, size_t n);
/* The E3's packed date (2 bytes) and time (2 bytes) of a Unix time, and back. */
void ev_e3_put_datetime(uint8_t out[4], int64_t unix_s);
int64_t ev_e3_get_datetime(const uint8_t in[4]);
int64_t ev_transmitter_time(const ev_state_t *st, int64_t now);
