/* State shared by the shim's translation units; not part of the Rust API.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 * TEST EQUIPMENT ONLY. */
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "eversense.h"

#define SHIM_MAX_SENT 600

extern ev_t g_ev;
extern int64_t g_now;
extern uint8_t g_sent[SHIM_MAX_SENT][EV_MTU_MAX];
extern size_t g_sent_n[SHIM_MAX_SENT];
extern int g_n_sent;
extern bool g_advertising;
extern char g_adv_name[16];
extern int g_disconnects;
extern int g_saves;
extern uint64_t g_rng;

uint64_t shim_next_u64(void);