/* State accessors for the differential test's final comparison.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 * TEST EQUIPMENT ONLY. */
#include <string.h>

#include "shim.h"
#include "shim_int.h"

void shim_serial(char out[8])
{
    memcpy(out, g_ev.st.serial, sizeof g_ev.st.serial);
}

void shim_sensor_id(uint8_t out[10])
{
    memcpy(out, g_ev.st.sensor_id, sizeof g_ev.st.sensor_id);
}

void shim_addr(uint8_t out[6])
{
    memcpy(out, g_ev.st.addr, sizeof g_ev.st.addr);
}

int64_t shim_clock_offset(void)
{
    return g_ev.st.clock_offset;
}

int32_t shim_tz_offset(void)
{
    return g_ev.st.tz_offset;
}

uint8_t shim_battery(void)
{
    return g_ev.st.battery;
}

uint8_t shim_signal(void)
{
    return g_ev.st.signal;
}

bool shim_vibrate(void)
{
    return g_ev.st.vibrate;
}

uint16_t shim_ble_disconnect(void)
{
    return g_ev.st.ble_disconnect;
}

uint8_t shim_rate_fall(void)
{
    return g_ev.st.rate_fall;
}

uint8_t shim_rate_rise(void)
{
    return g_ev.st.rate_rise;
}

bool shim_rate_fall_on(void)
{
    return g_ev.st.rate_fall_on;
}

bool shim_rate_rise_on(void)
{
    return g_ev.st.rate_rise_on;
}

uint8_t shim_pred_low_time(void)
{
    return g_ev.st.pred_low_time;
}

uint8_t shim_pred_high_time(void)
{
    return g_ev.st.pred_high_time;
}

bool shim_pred_low_on(void)
{
    return g_ev.st.pred_low_on;
}

bool shim_pred_high_on(void)
{
    return g_ev.st.pred_high_on;
}

bool shim_high_alarm_on(void)
{
    return g_ev.st.high_alarm_on;
}

uint16_t shim_high_alarm(void)
{
    return g_ev.st.high_alarm;
}

uint16_t shim_low_alarm(void)
{
    return g_ev.st.low_alarm;
}

uint8_t shim_high_repeat(void)
{
    return g_ev.st.high_repeat;
}

uint8_t shim_low_repeat(void)
{
    return g_ev.st.low_repeat;
}

uint16_t shim_low_target(void)
{
    return g_ev.st.low_target;
}

uint16_t shim_high_target(void)
{
    return g_ev.st.high_target;
}

uint16_t shim_calibrations(void)
{
    return g_ev.st.calibrations;
}

uint32_t shim_last_cal_t(void)
{
    return g_ev.st.last_cal_t;
}

uint16_t shim_last_cal(void)
{
    return g_ev.st.last_cal;
}

void shim_app_version(char out[17])
{
    memcpy(out, g_ev.st.app_version, sizeof g_ev.st.app_version);
}

uint16_t shim_n_rec(void)
{
    return g_ev.st.n_rec;
}

uint32_t shim_last_rec(void)
{
    return g_ev.st.last_rec;
}

void shim_record(uint16_t i, uint32_t *rec, uint32_t *t, uint16_t *glucose, uint8_t *trend)
{
    if (i >= g_ev.st.n_rec) {
        return;
    }
    *rec = g_ev.st.rec[i].rec;
    *t = g_ev.st.rec[i].t;
    *glucose = g_ev.st.rec[i].glucose;
    *trend = g_ev.st.rec[i].trend;
}

void shim_put_datetime(uint8_t out[4], int64_t unix_s)
{
    ev_e3_put_datetime(out, unix_s);
}

int64_t shim_get_datetime(const uint8_t in[4])
{
    return ev_e3_get_datetime(in);
}