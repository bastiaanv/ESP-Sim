/* Flat C API over the vendored eversense.c for the differential tests.
 * One model at a time, E3 only; the Rust test declares these in src/lib.rs.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 * TEST EQUIPMENT ONLY. */
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Lifecycle: a fresh E3 from the same seed the Rust core gets, connected
 * off; the test then ticks, connects and subscribes in lockstep. */
void shim_e3_new(uint64_t seed, int64_t now);
void shim_destroy(void);

/* Clock and radio. */
void shim_set_now(int64_t now);
void shim_connect(void);
void shim_disconnect(void);
void shim_set_mtu(uint16_t mtu);
void shim_subscribe(bool on);
void shim_tick(void);
void shim_service(void);

/* Driving. */
void shim_write(const uint8_t *p, size_t n);
void shim_add_reading(uint16_t glucose);
void shim_set_battery(uint8_t percent);
void shim_set_signal_loss(bool lost);
void shim_set_alarm(uint8_t code);

/* Notifications, in send order. */
int shim_n_sent(void);
size_t shim_sent_len(int i);
size_t shim_sent_copy(int i, uint8_t *out, size_t cap);

/* Radio state. */
bool shim_advertising(void);
void shim_adv_name(char out[16]);
int shim_disconnects(void);
int shim_saves(void);

/* State, for the final comparison. */
void shim_serial(char out[8]);
void shim_sensor_id(uint8_t out[10]);
void shim_addr(uint8_t out[6]);
int64_t shim_clock_offset(void);
int32_t shim_tz_offset(void); /* seconds east of UTC; the Rust core keeps minutes */
uint8_t shim_battery(void);
uint8_t shim_signal(void);
bool shim_vibrate(void);
uint16_t shim_ble_disconnect(void);
uint8_t shim_rate_fall(void);
uint8_t shim_rate_rise(void);
bool shim_rate_fall_on(void);
bool shim_rate_rise_on(void);
uint8_t shim_pred_low_time(void);
uint8_t shim_pred_high_time(void);
bool shim_pred_low_on(void);
bool shim_pred_high_on(void);
bool shim_high_alarm_on(void);
uint16_t shim_high_alarm(void);
uint16_t shim_low_alarm(void);
uint8_t shim_high_repeat(void);
uint8_t shim_low_repeat(void);
uint16_t shim_low_target(void);
uint16_t shim_high_target(void);
uint16_t shim_calibrations(void);
uint32_t shim_last_cal_t(void);
uint16_t shim_last_cal(void);
void shim_app_version(char out[17]);
uint16_t shim_n_rec(void);
uint32_t shim_last_rec(void);
void shim_record(uint16_t i, uint32_t *rec, uint32_t *t, uint16_t *glucose, uint8_t *trend);

/* The C datetime codec itself, for the sweep against the Rust codec. */
void shim_put_datetime(uint8_t out[4], int64_t unix_s);
int64_t shim_get_datetime(const uint8_t in[4]);

#ifdef __cplusplus
}
#endif