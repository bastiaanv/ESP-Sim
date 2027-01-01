//! Bluetooth on NimBLE (faithful Rust FFI port of `main/ble.c`).
//!
//! One board, two BLE devices:
//! - Pump (instance 0, public address or YpsoPump derived MAC)
//! - CGM (instance 1, own random static address)
//!
//! Preserves all phone-tested NimBLE workarounds:
//! - Split NVS bond store (`BOND_CGM_NS = 0x10`), installed inside `on_sync`
//!   after `ble_store_config_init`
//! - `restore_cgm_irks()` via `ble_hs_pvcy_add_entry` + `drop_stale_local_irk()`
//! - Re-pairing protection (`repair_begin` / `repair_end`) for pump & CGM
//! - Early link-up on `ADV_COMPLETE` reason 0 & non-fatal `connect_up()` (0x1A)
//! - `adv_watch()` via `espsim_core::adv_watch::AdvWatch` + `diag_line()`
//! - YpsoPump 5-peer LRU bond tracking + `forget_half()`
//! - Notify retry loop (100 × 5 ms on `BLE_HS_ENOMEM`)
//! - Off-NimBLE-task event queues for Pod, Medtrum, and Tandem
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    unused_mut,
    static_mut_refs
)]

use std::collections::VecDeque;
use std::ffi::{c_int, c_void, CString};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU16, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use esp_idf_sys as sys;
use espsim_core::adv_watch::AdvWatch;
use espsim_core::bond_half::{bond_cgm_irks, bond_half_pick, BondAddr, BondIrk, BOND_CGM_NS};

use crate::config::{PUMP_DANA, PUMP_MEDTRUM, PUMP_NONE, PUMP_POD, PUMP_TANDEM, PUMP_YPSO};
use crate::json_util;
use crate::store;

#[cfg(feature = "pump-dash")]
use espsim_dashpod::{
    dash_advertised_services, dash_o5_advertised_uuid, DashAdv, DashEv, DashEvType, DashPodType,
    DASH_ADVERTISED_NAME, DASH_PKT_MAX, DASH_WAIT_FOREVER,
};
#[cfg(not(feature = "pump-dash"))]
const DASH_ADVERTISED_NAME: &str = " :: Fake POD ::";
#[cfg(not(feature = "pump-dash"))]
const DASH_PKT_MAX: usize = 248;

#[cfg(feature = "pump-medtrum")]
use crate::medtrum_app::MedtrumEv;

#[cfg(feature = "pump-tandem")]
use crate::tandem_app::TandemEv;
#[cfg(feature = "pump-tandem")]
use espsim_tandem::{
    td_chr_uuid, td_chr_writable, td_manufacturer_data, TdChr, TdPairingState, TD_SERVICE_UUID16,
};

#[cfg(feature = "pump-dana")]
use crate::dana_app::DanaEv;
#[cfg(feature = "pump-dana")]
use espsim_dana::{NOTIFY_UUID16, SERVICE_UUID16, WRITE_UUID16};

#[cfg(feature = "pump-ypso")]
use espsim_ypso::{
    ypso_chr, ypso_has_chr, ypso_has_svc, ypso_svc_uuid, ypso_uuid_le, YpsoChr, YpsoFw, YpsoSvc,
    YPSO_PKT,
};

#[cfg(any(feature = "cgm-dexcom", feature = "cgm-air"))]
use espsim_cgm::CgmChr;
#[cfg(feature = "cgm-air")]
use espsim_cgm::{AirChr, AirPeer, AIR_CONNS, AIR_WRITE_AUTH};
#[cfg(not(feature = "cgm-air"))]
const AIR_CONNS: usize = 2;
#[cfg(feature = "cgm-eversense")]
use espsim_cgm::eversense::{E3_REQ_UUID_LE, E3_RSP_UUID_LE, E3_SVC_UUID_LE};

const POD_INSTANCE: u8 = 0;
const CGM_INSTANCE: u8 = 1;
const CONN_NONE: u16 = sys::BLE_HS_CONN_HANDLE_NONE as u16;
const YPSO_MAX_PEERS: usize = 5;
const MAX_BONDS: usize = sys::MYNEWT_VAL_BLE_STORE_MAX_BONDS as usize;
const BLE_ADDR_ANY: sys::ble_addr_t = sys::ble_addr_t {
    type_: 0,
    val: [0; 6],
};

// Private NimBLE symbols not exported in public headers (same forward decls as main/ble.c).
extern "C" {
    fn ble_store_config_init();
    fn ble_store_config_read(
        obj_type: c_int,
        key: *const sys::ble_store_key,
        val: *mut sys::ble_store_value,
    ) -> c_int;
    fn ble_store_config_write(obj_type: c_int, val: *const sys::ble_store_value) -> c_int;
    fn ble_store_config_delete(obj_type: c_int, key: *const sys::ble_store_key) -> c_int;
    fn ble_hs_pvcy_add_entry(addr: *const u8, addrtype: u8, irk: *const u8) -> c_int;
}

const fn uuid16(value: u16) -> sys::ble_uuid16_t {
    sys::ble_uuid16_t {
        u: sys::ble_uuid_t {
            type_: sys::BLE_UUID_TYPE_16 as u8,
        },
        value,
    }
}

const fn uuid128(value: [u8; 16]) -> sys::ble_uuid128_t {
    sys::ble_uuid128_t {
        u: sys::ble_uuid_t {
            type_: sys::BLE_UUID_TYPE_128 as u8,
        },
        value,
    }
}

const fn dash_uuid(b12: u8, b13: u8) -> sys::ble_uuid128_t {
    uuid128([
        0x5f, 0xdc, 0xd0, 0x03, 0x1e, 0x75, 0x7e, 0x8b, 0x64, 0x44, 0xed, 0xe3, b12, b13, 0x7e,
        0x1a,
    ])
}

const fn medtrum_uuid(b12: u8, b13: u8) -> sys::ble_uuid128_t {
    uuid128([
        0xb3, 0x58, 0x55, 0x40, 0x50, 0x60, 0x11, 0xe3, 0x8f, 0x96, 0x08, 0x00, b12, b13, 0x9a,
        0x66,
    ])
}

const fn dex_uuid(b12: u8, b13: u8) -> sys::ble_uuid128_t {
    uuid128([
        0xa5, 0x4e, 0x6a, 0xf8, 0xf1, 0x30, 0x94, 0xc5, 0x1c, 0x53, 0x9e, 0x84, b12, b13, 0x08,
        0xf8,
    ])
}

const fn air_uuid(x: u16) -> sys::ble_uuid128_t {
    uuid128([
        0x93,
        0x3d,
        0x87,
        0xbd,
        0x63,
        0xd6,
        0x47,
        0x86,
        0xe9,
        0x11,
        0x9d,
        0x5a,
        (x & 0xff) as u8,
        (x >> 8) as u8,
        0xde,
        0xc4,
    ])
}

#[inline]
fn addr_cmp(a: &sys::ble_addr_t, b: &sys::ble_addr_t) -> bool {
    a.type_ == b.type_ && a.val == b.val
}

#[inline]
fn is_addr_any(a: &sys::ble_addr_t) -> bool {
    addr_cmp(a, &BLE_ADDR_ANY)
}

#[inline]
fn hci_err(code: u32) -> c_int {
    (sys::BLE_HS_ERR_HCI_BASE + code) as c_int
}

struct EventQueue<T> {
    inner: Mutex<VecDeque<T>>,
    cv: Condvar,
    cap: usize,
}

impl<T> EventQueue<T> {
    const fn new(cap: usize) -> Self {
        Self {
            inner: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
            cap,
        }
    }

    fn push(&self, item: T, name: &str) {
        let mut q = self.inner.lock().unwrap();
        if q.len() >= self.cap {
            log::warn!("ble: {name} event queue full; packet dropped");
            return;
        }
        q.push_back(item);
        self.cv.notify_one();
    }

    fn pop_timeout(&self, timeout: Option<Duration>) -> Option<T> {
        let mut q = self.inner.lock().unwrap();
        if let Some(v) = q.pop_front() {
            return Some(v);
        }
        match timeout {
            None => loop {
                q = self.cv.wait(q).unwrap();
                if let Some(v) = q.pop_front() {
                    return Some(v);
                }
            },
            Some(dur) => {
                let deadline = Instant::now() + dur;
                loop {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        return q.pop_front();
                    }
                    let (nq, _) = self.cv.wait_timeout(q, rem).unwrap();
                    q = nq;
                    if let Some(v) = q.pop_front() {
                        return Some(v);
                    }
                }
            }
        }
    }
}

#[cfg(feature = "pump-dash")]
static POD_EVENTS: EventQueue<DashEv> = EventQueue::new(64);
#[cfg(feature = "pump-medtrum")]
static MEDTRUM_EVENTS: EventQueue<MedtrumEv> = EventQueue::new(16);
#[cfg(feature = "pump-tandem")]
static TANDEM_EVENTS: EventQueue<TandemEv> = EventQueue::new(16);
#[cfg(feature = "pump-dana")]
static DANA_EVENTS: EventQueue<DanaEv> = EventQueue::new(32);

/// What advertising set 1 carries. Exactly one kind at a time: it decides the
/// service UUID in the advertisement, the name and the address.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CgmAdvKind {
    Dexcom,
    Air,
    #[cfg(feature = "cgm-eversense")]
    E3,
}

struct AdvState {
    pod_type: u8,
    adv_id: Option<[u8; 4]>,
    adv_pdm_id: Option<[u8; 4]>,
    adv_fault: u8,
    adv_alerts: u8,
    cgm_on: bool,
    cgm_kind: CgmAdvKind,
    cgm_name: String,
    cgm_addr: [u8; 6],
    medtrum_on: bool,
    medtrum_sn: [u8; 4],
    tandem_set: bool,
    tandem_state: u8,
    tandem_name: String,
    dana_name: String,
    ypso_name: String,
    pump_watch: AdvWatch,
    cgm_watch: AdvWatch,
}

impl AdvState {
    const fn new() -> Self {
        Self {
            pod_type: 0,
            adv_id: None,
            adv_pdm_id: None,
            adv_fault: 0,
            adv_alerts: 0,
            cgm_on: false,
            cgm_kind: CgmAdvKind::Dexcom,
            cgm_name: String::new(),
            cgm_addr: [0; 6],
            medtrum_on: false,
            medtrum_sn: [0; 4],
            tandem_set: false,
            tandem_state: 0,
            tandem_name: String::new(),
            dana_name: String::new(),
            ypso_name: String::new(),
            pump_watch: AdvWatch::new(),
            cgm_watch: AdvWatch::new(),
        }
    }
}

static ADV: Mutex<AdvState> = Mutex::new(AdvState::new());

static YPSO_MODE: AtomicBool = AtomicBool::new(false);
static MEDTRUM_MODE: AtomicBool = AtomicBool::new(false);
static TANDEM_MODE: AtomicBool = AtomicBool::new(false);
static DANA_MODE: AtomicBool = AtomicBool::new(false);
static PUMP_NONE_MODE: AtomicBool = AtomicBool::new(false);
static SYNCED: AtomicBool = AtomicBool::new(false);
static MEDTRUM_STATUS_NOTIFY: AtomicBool = AtomicBool::new(false);
static LISTENING: AtomicBool = AtomicBool::new(false);

static PASSKEY_SHOWN: AtomicI32 = AtomicI32::new(-1);
static STORE_NS_FORCE: AtomicI32 = AtomicI32::new(-1);

static POD_CONN: AtomicU16 = AtomicU16::new(CONN_NONE);
static CGM_CONNS: [AtomicU16; AIR_CONNS] = [AtomicU16::new(CONN_NONE), AtomicU16::new(CONN_NONE)];
static MEDTRUM_CONN: AtomicU16 = AtomicU16::new(CONN_NONE);
static TANDEM_CONN: AtomicU16 = AtomicU16::new(CONN_NONE);
static DANA_CONN: AtomicU16 = AtomicU16::new(CONN_NONE);
static DANA_PASSKEY: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static OWN_ADDR_TYPE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

// Characteristic value handles populated by NimBLE during registration.
static mut CMD_HANDLE: u16 = 0;
static mut DATA_HANDLE: u16 = 0;
static mut O5_DATA_HANDLE: u16 = 0;
static mut MEDTRUM_READ_HANDLE: u16 = 0;
static mut MEDTRUM_WRITE_HANDLE: u16 = 0;
static mut DEX_HANDLE: [u16; 4] = [0; 4];
static mut AIR_HANDLE: [u16; 10] = [0; 10];
static mut YPSO_HANDLE: [u16; 45] = [0; 45];
static mut TANDEM_HANDLE: [u16; 6] = [0; 6];
static mut TANDEM_FFE8_HANDLE: u16 = 0;
static mut DANA_NOTIFY_HANDLE: u16 = 0;
static mut DANA_WRITE_HANDLE: u16 = 0;
static mut E3_REQ_HANDLE: u16 = 0;
static mut E3_RSP_HANDLE: u16 = 0;

// Static UUID descriptors referenced by NimBLE GATT tables.
static GAP_SVC_UUID: sys::ble_uuid16_t = uuid16(0x1800);
static GAP_NAME_UUID: sys::ble_uuid16_t = uuid16(0x2a00);
static GAP_APPEARANCE_UUID: sys::ble_uuid16_t = uuid16(0x2a01);

static POD_SVC_UUID: sys::ble_uuid128_t = dash_uuid(0x24, 0x40);
static POD_CMD_UUID: sys::ble_uuid128_t = dash_uuid(0x41, 0x24);
static POD_DATA_UUID: sys::ble_uuid128_t = dash_uuid(0x42, 0x24);
static POD_O5_DATA_UUID: sys::ble_uuid128_t = dash_uuid(0x43, 0x24);

static MEDTRUM_SVC_UUID: sys::ble_uuid128_t = medtrum_uuid(0x01, 0x90);
static MEDTRUM_READ_UUID: sys::ble_uuid128_t = medtrum_uuid(0x20, 0x91);
static MEDTRUM_WRITE_UUID: sys::ble_uuid128_t = medtrum_uuid(0x01, 0x91);

static DEX_SVC_UUID: sys::ble_uuid128_t = dex_uuid(0x32, 0x35);
static DEX_ADV_UUID: sys::ble_uuid16_t = uuid16(0xfebc);
static DEX_CHR_UUID: [sys::ble_uuid128_t; 4] = [
    dex_uuid(0x33, 0x35),
    dex_uuid(0x34, 0x35),
    dex_uuid(0x35, 0x35),
    dex_uuid(0x36, 0x35),
];

static AIR_SVC_INFO: sys::ble_uuid128_t = air_uuid(0x7bda);
static AIR_SVC_SCAN: sys::ble_uuid128_t = air_uuid(0x9a20);
static AIR_SVC_CTL: sys::ble_uuid128_t = air_uuid(0x9dc2);
static AIR_CHR_UUID: [sys::ble_uuid128_t; 10] = [
    air_uuid(0x7e96),
    air_uuid(0x83c8),
    air_uuid(0x8544),
    air_uuid(0x86a2),
    air_uuid(0x87e2),
    air_uuid(0x89ae),
    air_uuid(0x8af8),
    air_uuid(0x9b74),
    air_uuid(0x9ee4),
    air_uuid(0xc61c),
];

#[cfg(feature = "cgm-eversense")]
static E3_SVC_UUID: sys::ble_uuid128_t = uuid128(E3_SVC_UUID_LE);
#[cfg(feature = "cgm-eversense")]
static E3_REQ_UUID: sys::ble_uuid128_t = uuid128(E3_REQ_UUID_LE);
#[cfg(feature = "cgm-eversense")]
static E3_RSP_UUID: sys::ble_uuid128_t = uuid128(E3_RSP_UUID_LE);

static TANDEM_SVC_UUID: sys::ble_uuid16_t = uuid16(0xfdfb);
static TANDEM_FDFA_UUID: sys::ble_uuid16_t = uuid16(0xfdfa);
static DIS_SVC_UUID: sys::ble_uuid16_t = uuid16(0x180a);
static DIS_MFG_UUID: sys::ble_uuid16_t = uuid16(0x2a29);
static DIS_MODEL_UUID: sys::ble_uuid16_t = uuid16(0x2a24);
static DIS_SERIAL_UUID: sys::ble_uuid16_t = uuid16(0x2a25);
static DIS_SW_UUID: sys::ble_uuid16_t = uuid16(0x2a28);

#[cfg(feature = "pump-dana")]
static DANA_SVC_UUID: sys::ble_uuid16_t = uuid16(SERVICE_UUID16);
#[cfg(feature = "pump-dana")]
static DANA_NOTIFY_UUID: sys::ble_uuid16_t = uuid16(NOTIFY_UUID16);
#[cfg(feature = "pump-dana")]
static DANA_WRITE_UUID: sys::ble_uuid16_t = uuid16(WRITE_UUID16);

static mut GAP_LISTENER: sys::ble_gap_event_listener = sys::ble_gap_event_listener {
    fn_: None,
    arg: std::ptr::null_mut(),
    link: sys::ble_gap_event_listener__bindgen_ty_1 {
        sle_next: std::ptr::null_mut(),
    },
};

struct RepairState {
    held: bool,
    conn: u16,
    ns: i32,
    has_ours: bool,
    has_theirs: bool,
    ours: sys::ble_store_value_sec,
    theirs: sys::ble_store_value_sec,
}

impl RepairState {
    const fn empty() -> Self {
        Self {
            held: false,
            conn: CONN_NONE,
            ns: 0,
            has_ours: false,
            has_theirs: false,
            ours: unsafe { std::mem::zeroed() },
            theirs: unsafe { std::mem::zeroed() },
        }
    }
}

static mut PUMP_REPAIR: RepairState = RepairState::empty();
static mut CGM_REPAIR: RepairState = RepairState::empty();

fn set_name(instance: u8) -> &'static str {
    if instance == POD_INSTANCE {
        if PUMP_NONE_MODE.load(Ordering::Relaxed) {
            "none"
        } else if MEDTRUM_MODE.load(Ordering::Relaxed) {
            "Medtrum base"
        } else if YPSO_MODE.load(Ordering::Relaxed) {
            "YpsoPump"
        } else if TANDEM_MODE.load(Ordering::Relaxed) {
            "Tandem pump"
        } else if DANA_MODE.load(Ordering::Relaxed) {
            "Dana-i"
        } else {
            "pod"
        }
    } else {
        match ADV.lock().unwrap().cgm_kind {
            #[cfg(feature = "cgm-eversense")]
            CgmAdvKind::E3 => "Eversense E3",
            CgmAdvKind::Air => "CareSens Air",
            CgmAdvKind::Dexcom => "Dexcom",
        }
    }
}

fn cgm_slot(h: u16) -> isize {
    if h == CONN_NONE {
        return -1;
    }
    for (i, slot) in CGM_CONNS.iter().enumerate() {
        if slot.load(Ordering::Relaxed) == h {
            return i as isize;
        }
    }
    -1
}

unsafe fn mbuf_flat(om: *mut sys::os_mbuf, buf: &mut [u8]) -> Result<usize, c_int> {
    let mut pkt_len = 0usize;
    let mut cur = om;
    while !cur.is_null() {
        pkt_len += (*cur).om_len as usize;
        cur = (*cur).om_next.sle_next;
    }
    if pkt_len > buf.len() {
        return Err(sys::BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN as c_int);
    }
    let mut out_len: u16 = 0;
    let rc = sys::ble_hs_mbuf_to_flat(
        om,
        buf.as_mut_ptr() as *mut c_void,
        buf.len() as u16,
        &mut out_len,
    );
    if rc == 0 {
        Ok(out_len as usize)
    } else {
        Err(sys::BLE_ATT_ERR_UNLIKELY as c_int)
    }
}

// ---- GATT access callbacks ---------------------------------------------------

extern "C" fn gap_access(
    conn_handle: u16,
    _attr_handle: u16,
    ctxt: *mut sys::ble_gatt_access_ctxt,
    _arg: *mut c_void,
) -> c_int {
    unsafe {
        if (*ctxt).op as u32 != sys::BLE_GATT_ACCESS_OP_READ_CHR {
            return sys::BLE_ATT_ERR_REQ_NOT_SUPPORTED as c_int;
        }
        let chr = (*ctxt).__bindgen_anon_1.chr;
        if sys::ble_uuid_cmp((*chr).uuid, &GAP_APPEARANCE_UUID.u) == 0 {
            let appearance: u16 = 0;
            return if sys::os_mbuf_append((*ctxt).om, &appearance as *const u16 as *const c_void, 2)
                == 0
            {
                0
            } else {
                sys::BLE_ATT_ERR_INSUFFICIENT_RES as c_int
            };
        }
        let name = {
            let st = ADV.lock().unwrap();
            if cgm_slot(conn_handle) >= 0 {
                st.cgm_name.clone()
            } else if PUMP_NONE_MODE.load(Ordering::Relaxed) {
                if st.cgm_name.is_empty() {
                    "ESP-Sim".to_string()
                } else {
                    st.cgm_name.clone()
                }
            } else if YPSO_MODE.load(Ordering::Relaxed) {
                st.ypso_name.clone()
            } else if TANDEM_MODE.load(Ordering::Relaxed) {
                st.tandem_name.clone()
            } else if DANA_MODE.load(Ordering::Relaxed) {
                st.dana_name.clone()
            } else if MEDTRUM_MODE.load(Ordering::Relaxed) {
                "MT".to_string()
            } else {
                DASH_ADVERTISED_NAME.to_string()
            }
        };
        if sys::os_mbuf_append(
            (*ctxt).om,
            name.as_ptr() as *const c_void,
            name.len() as u16,
        ) == 0
        {
            0
        } else {
            sys::BLE_ATT_ERR_INSUFFICIENT_RES as c_int
        }
    }
}

#[cfg(feature = "pump-dash")]
extern "C" fn pod_access(
    conn_handle: u16,
    attr_handle: u16,
    ctxt: *mut sys::ble_gatt_access_ctxt,
    _arg: *mut c_void,
) -> c_int {
    unsafe {
        if (*ctxt).op as u32 != sys::BLE_GATT_ACCESS_OP_WRITE_CHR {
            return sys::BLE_ATT_ERR_REQ_NOT_SUPPORTED as c_int;
        }
        let mut buf = [0u8; DASH_PKT_MAX];
        let len = match mbuf_flat((*ctxt).om, &mut buf) {
            Ok(n) => n,
            Err(rc) => return rc,
        };
        if conn_handle != POD_CONN.load(Ordering::Relaxed) {
            return 0;
        }
        let kind = if attr_handle == CMD_HANDLE {
            DashEvType::Cmd
        } else {
            DashEvType::Data
        };
        POD_EVENTS.push(DashEv::packet(kind, &buf[..len]), "pod");
        0
    }
}

#[cfg(feature = "pump-medtrum")]
extern "C" fn medtrum_read_access(
    _conn_handle: u16,
    _attr_handle: u16,
    ctxt: *mut sys::ble_gatt_access_ctxt,
    _arg: *mut c_void,
) -> c_int {
    unsafe {
        if (*ctxt).op as u32 == sys::BLE_GATT_ACCESS_OP_READ_CHR {
            0
        } else {
            sys::BLE_ATT_ERR_REQ_NOT_SUPPORTED as c_int
        }
    }
}

#[cfg(feature = "pump-medtrum")]
extern "C" fn medtrum_write_access(
    conn_handle: u16,
    _attr_handle: u16,
    ctxt: *mut sys::ble_gatt_access_ctxt,
    _arg: *mut c_void,
) -> c_int {
    unsafe {
        if (*ctxt).op as u32 != sys::BLE_GATT_ACCESS_OP_WRITE_CHR {
            return sys::BLE_ATT_ERR_REQ_NOT_SUPPORTED as c_int;
        }
        let mut buf = [0u8; 256];
        let len = match mbuf_flat((*ctxt).om, &mut buf) {
            Ok(n) => n,
            Err(rc) => return rc,
        };
        if conn_handle != MEDTRUM_CONN.load(Ordering::Relaxed) {
            return 0;
        }
        MEDTRUM_EVENTS.push(MedtrumEv::Write(buf[..len].to_vec()), "Medtrum");
        0
    }
}

#[cfg(any(feature = "cgm-dexcom", feature = "cgm-air"))]
extern "C" fn dex_access(
    conn_handle: u16,
    _attr_handle: u16,
    ctxt: *mut sys::ble_gatt_access_ctxt,
    arg: *mut c_void,
) -> c_int {
    unsafe {
        let chr = match arg as usize {
            0 => CgmChr::Comm,
            1 => CgmChr::Control,
            2 => CgmChr::Auth,
            _ => CgmChr::Backfill,
        };
        let ours = conn_handle == CGM_CONNS[0].load(Ordering::Relaxed);
        if (*ctxt).op as u32 == sys::BLE_GATT_ACCESS_OP_READ_CHR {
            let mut buf = [0u8; 32];
            let n = if ours {
                crate::cgm_app::on_read(chr, &mut buf)
            } else {
                0
            };
            return if sys::os_mbuf_append((*ctxt).om, buf.as_ptr() as *const c_void, n as u16) == 0
            {
                0
            } else {
                sys::BLE_ATT_ERR_INSUFFICIENT_RES as c_int
            };
        }
        if (*ctxt).op as u32 != sys::BLE_GATT_ACCESS_OP_WRITE_CHR {
            return sys::BLE_ATT_ERR_REQ_NOT_SUPPORTED as c_int;
        }
        let mut buf = [0u8; 32];
        let len = match mbuf_flat((*ctxt).om, &mut buf) {
            Ok(n) => n,
            Err(rc) => return rc,
        };
        if ours {
            crate::cgm_app::on_write(chr, &buf[..len]);
        }
        0
    }
}

#[cfg(feature = "cgm-air")]
extern "C" fn air_access(
    conn_handle: u16,
    _attr_handle: u16,
    ctxt: *mut sys::ble_gatt_access_ctxt,
    arg: *mut c_void,
) -> c_int {
    unsafe {
        let chr = match arg as usize {
            0 => AirChr::Info1,
            1 => AirChr::Model,
            2 => AirChr::Serial,
            3 => AirChr::Fw,
            4 => AirChr::Hw,
            5 => AirChr::Sw,
            6 => AirChr::Manufacturer,
            7 => AirChr::Records,
            8 => AirChr::Control,
            _ => AirChr::Handshake,
        };
        let slot = if crate::cgm_app::is_air() {
            cgm_slot(conn_handle)
        } else {
            -1
        };
        if (*ctxt).op as u32 == sys::BLE_GATT_ACCESS_OP_READ_CHR {
            let mut buf = [0u8; 32];
            let n = if slot >= 0 {
                crate::cgm_app::air_on_read(slot as usize, chr, &mut buf)
            } else {
                0
            };
            return if sys::os_mbuf_append((*ctxt).om, buf.as_ptr() as *const c_void, n as u16) == 0
            {
                0
            } else {
                sys::BLE_ATT_ERR_INSUFFICIENT_RES as c_int
            };
        }
        if (*ctxt).op as u32 != sys::BLE_GATT_ACCESS_OP_WRITE_CHR {
            return sys::BLE_ATT_ERR_REQ_NOT_SUPPORTED as c_int;
        }
        let mut buf = [0u8; 64];
        let len = match mbuf_flat((*ctxt).om, &mut buf) {
            Ok(n) => n,
            Err(rc) => return rc,
        };
        if slot < 0 {
            return 0;
        }
        if crate::cgm_app::air_on_write(slot as usize, chr, &buf[..len]) == AIR_WRITE_AUTH {
            sys::BLE_ATT_ERR_INSUFFICIENT_AUTHEN as c_int
        } else {
            0
        }
    }
}

#[cfg(feature = "cgm-eversense")]
extern "C" fn e3_access(
    conn_handle: u16,
    _attr_handle: u16,
    ctxt: *mut sys::ble_gatt_access_ctxt,
    _arg: *mut c_void,
) -> c_int {
    unsafe {
        if (*ctxt).op as u32 != sys::BLE_GATT_ACCESS_OP_WRITE_CHR {
            return sys::BLE_ATT_ERR_REQ_NOT_SUPPORTED as c_int;
        }
        let mut buf = [0u8; 32];
        let len = match mbuf_flat((*ctxt).om, &mut buf) {
            Ok(n) => n,
            Err(rc) => return rc,
        };
        if conn_handle != CGM_CONNS[0].load(Ordering::Relaxed) {
            return 0;
        }
        // Only a copy here: the protocol and the NVS save run on the E3
        // service thread, never inside this callback.
        crate::eversense_app::push_write(buf[..len].to_vec());
        0
    }
}

#[cfg(feature = "pump-ypso")]
extern "C" fn ypso_access(
    conn_handle: u16,
    _attr_handle: u16,
    ctxt: *mut sys::ble_gatt_access_ctxt,
    arg: *mut c_void,
) -> c_int {
    unsafe {
        if conn_handle != POD_CONN.load(Ordering::Relaxed) {
            return sys::BLE_ATT_ERR_UNLIKELY as c_int;
        }
        let c: YpsoChr = std::mem::transmute(arg as u8);
        if (*ctxt).op as u32 == sys::BLE_GATT_ACCESS_OP_READ_CHR {
            let mut buf = [0u8; 64];
            match crate::ypso_app::on_read(c, &mut buf) {
                Ok(n) => {
                    return if sys::os_mbuf_append(
                        (*ctxt).om,
                        buf.as_ptr() as *const c_void,
                        n as u16,
                    ) == 0
                    {
                        0
                    } else {
                        sys::BLE_ATT_ERR_INSUFFICIENT_RES as c_int
                    };
                }
                Err(rc) => return c_int::from(rc),
            }
        }
        if (*ctxt).op as u32 != sys::BLE_GATT_ACCESS_OP_WRITE_CHR {
            return sys::BLE_ATT_ERR_REQ_NOT_SUPPORTED as c_int;
        }
        let mut buf = [0u8; YPSO_PKT + 8];
        let len = match mbuf_flat((*ctxt).om, &mut buf) {
            Ok(n) => n,
            Err(rc) => return rc,
        };
        c_int::from(crate::ypso_app::on_write(c, &buf[..len]))
    }
}

#[cfg(feature = "pump-tandem")]
extern "C" fn tandem_access(
    conn_handle: u16,
    _attr_handle: u16,
    ctxt: *mut sys::ble_gatt_access_ctxt,
    arg: *mut c_void,
) -> c_int {
    unsafe {
        let Some(chr) = TdChr::from_u8(arg as u8) else {
            return sys::BLE_ATT_ERR_REQ_NOT_SUPPORTED as c_int;
        };
        if (*ctxt).op as u32 != sys::BLE_GATT_ACCESS_OP_WRITE_CHR || !td_chr_writable(chr) {
            return sys::BLE_ATT_ERR_REQ_NOT_SUPPORTED as c_int;
        }
        let mut buf = [0u8; 256];
        let len = match mbuf_flat((*ctxt).om, &mut buf) {
            Ok(n) => n,
            Err(rc) => return rc,
        };
        if conn_handle != TANDEM_CONN.load(Ordering::Relaxed) {
            return 0;
        }
        TANDEM_EVENTS.push(
            TandemEv::Write {
                chr,
                data: buf[..len].to_vec(),
            },
            "Tandem",
        );
        0
    }
}

#[cfg(feature = "pump-tandem")]
extern "C" fn tandem_dis_access(
    _conn_handle: u16,
    _attr_handle: u16,
    ctxt: *mut sys::ble_gatt_access_ctxt,
    arg: *mut c_void,
) -> c_int {
    unsafe {
        if (*ctxt).op as u32 != sys::BLE_GATT_ACCESS_OP_READ_CHR {
            return sys::BLE_ATT_ERR_REQ_NOT_SUPPORTED as c_int;
        }
        let text = match arg as usize {
            1 => "Tandem Diabetes Care".to_string(),
            2 => "X2".to_string(),
            3 => "3553172181".to_string(),
            _ => {
                let name = ADV.lock().unwrap().tandem_name.clone();
                if name.len() > 9 {
                    name[9..].to_string()
                } else {
                    name
                }
            }
        };
        if sys::os_mbuf_append(
            (*ctxt).om,
            text.as_ptr() as *const c_void,
            text.len() as u16,
        ) == 0
        {
            0
        } else {
            sys::BLE_ATT_ERR_INSUFFICIENT_RES as c_int
        }
    }
}

#[cfg(feature = "pump-tandem")]
extern "C" fn tandem_unused_access(
    _conn_handle: u16,
    _attr_handle: u16,
    ctxt: *mut sys::ble_gatt_access_ctxt,
    _arg: *mut c_void,
) -> c_int {
    unsafe {
        if (*ctxt).op as u32 == sys::BLE_GATT_ACCESS_OP_WRITE_CHR {
            0
        } else {
            sys::BLE_ATT_ERR_REQ_NOT_SUPPORTED as c_int
        }
    }
}

#[cfg(feature = "pump-dana")]
extern "C" fn dana_notify_access(
    _conn_handle: u16,
    _attr_handle: u16,
    ctxt: *mut sys::ble_gatt_access_ctxt,
    _arg: *mut c_void,
) -> c_int {
    unsafe {
        if (*ctxt).op as u32 == sys::BLE_GATT_ACCESS_OP_READ_CHR {
            0
        } else {
            sys::BLE_ATT_ERR_REQ_NOT_SUPPORTED as c_int
        }
    }
}

#[cfg(feature = "pump-dana")]
extern "C" fn dana_write_access(
    conn_handle: u16,
    _attr_handle: u16,
    ctxt: *mut sys::ble_gatt_access_ctxt,
    _arg: *mut c_void,
) -> c_int {
    unsafe {
        if (*ctxt).op as u32 != sys::BLE_GATT_ACCESS_OP_WRITE_CHR {
            return sys::BLE_ATT_ERR_REQ_NOT_SUPPORTED as c_int;
        }
        let mut buf = [0u8; 256];
        let len = match mbuf_flat((*ctxt).om, &mut buf) {
            Ok(n) => n,
            Err(rc) => return rc,
        };
        if conn_handle != DANA_CONN.load(Ordering::Relaxed) {
            return 0;
        }
        DANA_EVENTS.push(DanaEv::Write(buf[..len].to_vec()), "Dana-i");
        0
    }
}

// ---- GATT service table builders ---------------------------------------------

#[cfg(feature = "cgm-eversense")]
fn build_e3_services() -> *const sys::ble_gatt_svc_def {
    let chrs = vec![
        sys::ble_gatt_chr_def {
            uuid: &E3_REQ_UUID.u,
            access_cb: Some(e3_access),
            flags: (sys::BLE_GATT_CHR_F_WRITE | sys::BLE_GATT_CHR_F_WRITE_NO_RSP) as u16,
            val_handle: std::ptr::addr_of_mut!(E3_REQ_HANDLE),
            ..Default::default()
        },
        sys::ble_gatt_chr_def {
            uuid: &E3_RSP_UUID.u,
            access_cb: Some(e3_access),
            flags: sys::BLE_GATT_CHR_F_NOTIFY as u16,
            val_handle: std::ptr::addr_of_mut!(E3_RSP_HANDLE),
            ..Default::default()
        },
        sys::ble_gatt_chr_def::default(),
    ];
    leak_svcs(vec![
        sys::ble_gatt_svc_def {
            type_: sys::BLE_GATT_SVC_TYPE_PRIMARY as u8,
            uuid: &E3_SVC_UUID.u,
            characteristics: leak_chrs(chrs),
            ..Default::default()
        },
        sys::ble_gatt_svc_def::default(),
    ])
}

fn leak_svcs(svcs: Vec<sys::ble_gatt_svc_def>) -> *const sys::ble_gatt_svc_def {
    Box::leak(svcs.into_boxed_slice()).as_ptr()
}

fn leak_chrs(chrs: Vec<sys::ble_gatt_chr_def>) -> *const sys::ble_gatt_chr_def {
    Box::leak(chrs.into_boxed_slice()).as_ptr()
}

fn build_gap_services() -> *const sys::ble_gatt_svc_def {
    let chrs = vec![
        sys::ble_gatt_chr_def {
            uuid: &GAP_NAME_UUID.u,
            access_cb: Some(gap_access),
            flags: sys::BLE_GATT_CHR_F_READ as u16,
            ..Default::default()
        },
        sys::ble_gatt_chr_def {
            uuid: &GAP_APPEARANCE_UUID.u,
            access_cb: Some(gap_access),
            flags: sys::BLE_GATT_CHR_F_READ as u16,
            ..Default::default()
        },
        sys::ble_gatt_chr_def::default(),
    ];
    leak_svcs(vec![
        sys::ble_gatt_svc_def {
            type_: sys::BLE_GATT_SVC_TYPE_PRIMARY as u8,
            uuid: &GAP_SVC_UUID.u,
            characteristics: leak_chrs(chrs),
            ..Default::default()
        },
        sys::ble_gatt_svc_def::default(),
    ])
}

#[cfg(feature = "pump-dash")]
fn build_pod_services() -> *const sys::ble_gatt_svc_def {
    let fl = (sys::BLE_GATT_CHR_F_WRITE
        | sys::BLE_GATT_CHR_F_WRITE_NO_RSP
        | sys::BLE_GATT_CHR_F_NOTIFY) as u16;
    let chrs = vec![
        sys::ble_gatt_chr_def {
            uuid: &POD_CMD_UUID.u,
            access_cb: Some(pod_access),
            flags: fl,
            val_handle: std::ptr::addr_of_mut!(CMD_HANDLE),
            ..Default::default()
        },
        sys::ble_gatt_chr_def {
            uuid: &POD_DATA_UUID.u,
            access_cb: Some(pod_access),
            flags: fl,
            val_handle: std::ptr::addr_of_mut!(DATA_HANDLE),
            ..Default::default()
        },
        sys::ble_gatt_chr_def {
            uuid: &POD_O5_DATA_UUID.u,
            access_cb: Some(pod_access),
            flags: fl,
            val_handle: std::ptr::addr_of_mut!(O5_DATA_HANDLE),
            ..Default::default()
        },
        sys::ble_gatt_chr_def::default(),
    ];
    leak_svcs(vec![
        sys::ble_gatt_svc_def {
            type_: sys::BLE_GATT_SVC_TYPE_PRIMARY as u8,
            uuid: &POD_SVC_UUID.u,
            characteristics: leak_chrs(chrs),
            ..Default::default()
        },
        sys::ble_gatt_svc_def::default(),
    ])
}

#[cfg(feature = "pump-medtrum")]
fn build_medtrum_services() -> *const sys::ble_gatt_svc_def {
    let chrs = vec![
        sys::ble_gatt_chr_def {
            uuid: &MEDTRUM_READ_UUID.u,
            access_cb: Some(medtrum_read_access),
            flags: (sys::BLE_GATT_CHR_F_READ | sys::BLE_GATT_CHR_F_NOTIFY) as u16,
            val_handle: std::ptr::addr_of_mut!(MEDTRUM_READ_HANDLE),
            ..Default::default()
        },
        sys::ble_gatt_chr_def {
            uuid: &MEDTRUM_WRITE_UUID.u,
            access_cb: Some(medtrum_write_access),
            flags: (sys::BLE_GATT_CHR_F_WRITE
                | sys::BLE_GATT_CHR_F_WRITE_NO_RSP
                | sys::BLE_GATT_CHR_F_NOTIFY) as u16,
            val_handle: std::ptr::addr_of_mut!(MEDTRUM_WRITE_HANDLE),
            ..Default::default()
        },
        sys::ble_gatt_chr_def::default(),
    ];
    leak_svcs(vec![
        sys::ble_gatt_svc_def {
            type_: sys::BLE_GATT_SVC_TYPE_PRIMARY as u8,
            uuid: &MEDTRUM_SVC_UUID.u,
            characteristics: leak_chrs(chrs),
            ..Default::default()
        },
        sys::ble_gatt_svc_def::default(),
    ])
}

#[cfg(feature = "pump-ypso")]
fn build_ypso_services(fw_id: u8) -> *const sys::ble_gatt_svc_def {
    let fw = YpsoFw::from_u8(fw_id);
    let mut svcs = Vec::new();
    for s_idx in 0..5u8 {
        let s = match s_idx {
            0 => YpsoSvc::Base,
            1 => YpsoSvc::Settings,
            2 => YpsoSvc::History,
            3 => YpsoSvc::Control,
            _ => YpsoSvc::Crypto,
        };
        if !ypso_has_svc(fw, s) {
            continue;
        }
        let svc_uuid = Box::leak(Box::new(uuid128(ypso_uuid_le(ypso_svc_uuid(s)))));
        let mut chrs = Vec::new();
        for c_idx in 0..45u8 {
            let c: YpsoChr = unsafe { std::mem::transmute(c_idx) };
            let ci = ypso_chr(c);
            if ci.svc != s || !ypso_has_chr(fw, c) {
                continue;
            }
            let cu = Box::leak(Box::new(uuid128(ypso_uuid_le(ci.uuid))));
            let open = ci.clear
                && c != YpsoChr::AuthPassword
                && c != YpsoChr::ExtendedRead
                && c != YpsoChr::WriteChallenge;
            let mut fl = 0u16;
            if ci.read {
                fl |= sys::BLE_GATT_CHR_F_READ as u16;
                if !open {
                    fl |= sys::BLE_GATT_CHR_F_READ_ENC as u16;
                }
            }
            if ci.write {
                fl |= (sys::BLE_GATT_CHR_F_WRITE | sys::BLE_GATT_CHR_F_WRITE_ENC) as u16;
            }
            chrs.push(sys::ble_gatt_chr_def {
                uuid: &cu.u,
                access_cb: Some(ypso_access),
                arg: c_idx as usize as *mut c_void,
                flags: fl,
                val_handle: unsafe { std::ptr::addr_of_mut!(YPSO_HANDLE[c_idx as usize]) },
                ..Default::default()
            });
        }
        chrs.push(sys::ble_gatt_chr_def::default());
        svcs.push(sys::ble_gatt_svc_def {
            type_: sys::BLE_GATT_SVC_TYPE_PRIMARY as u8,
            uuid: &svc_uuid.u,
            characteristics: leak_chrs(chrs),
            ..Default::default()
        });
    }
    svcs.push(sys::ble_gatt_svc_def::default());
    leak_svcs(svcs)
}

#[cfg(feature = "pump-tandem")]
fn build_tandem_services() -> *const sys::ble_gatt_svc_def {
    let order = [
        TdChr::CurrentStatus,
        TdChr::QualifyingEvents,
        TdChr::HistoryLog,
        TdChr::Authorization,
        TdChr::Control,
        TdChr::ControlStream,
    ];
    let mut chrs = Vec::new();
    for c in order {
        let cu = Box::leak(Box::new(uuid128(json_util::uuid_le(td_chr_uuid(c)))));
        let fl = if td_chr_writable(c) {
            (sys::BLE_GATT_CHR_F_WRITE
                | sys::BLE_GATT_CHR_F_WRITE_NO_RSP
                | sys::BLE_GATT_CHR_F_NOTIFY) as u16
        } else {
            sys::BLE_GATT_CHR_F_NOTIFY as u16
        };
        chrs.push(sys::ble_gatt_chr_def {
            uuid: &cu.u,
            access_cb: Some(tandem_access),
            arg: c as u8 as usize as *mut c_void,
            flags: fl,
            val_handle: unsafe { std::ptr::addr_of_mut!(TANDEM_HANDLE[c as usize]) },
            ..Default::default()
        });
    }
    chrs.push(sys::ble_gatt_chr_def::default());

    let ffe7 = Box::leak(Box::new(uuid128(json_util::uuid_le(
        "7b83ffe7-9f77-4e5c-8064-aae2c24838b9",
    ))));
    let ffe8 = Box::leak(Box::new(uuid128(json_util::uuid_le(
        "7b83ffe8-9f77-4e5c-8064-aae2c24838b9",
    ))));
    let dis_chrs = vec![
        sys::ble_gatt_chr_def {
            uuid: &DIS_MFG_UUID.u,
            access_cb: Some(tandem_dis_access),
            arg: 1usize as *mut c_void,
            flags: sys::BLE_GATT_CHR_F_READ as u16,
            ..Default::default()
        },
        sys::ble_gatt_chr_def {
            uuid: &DIS_MODEL_UUID.u,
            access_cb: Some(tandem_dis_access),
            arg: 2usize as *mut c_void,
            flags: sys::BLE_GATT_CHR_F_READ as u16,
            ..Default::default()
        },
        sys::ble_gatt_chr_def {
            uuid: &DIS_SERIAL_UUID.u,
            access_cb: Some(tandem_dis_access),
            arg: std::ptr::null_mut(),
            flags: sys::BLE_GATT_CHR_F_READ as u16,
            ..Default::default()
        },
        sys::ble_gatt_chr_def {
            uuid: &DIS_SW_UUID.u,
            access_cb: Some(tandem_dis_access),
            arg: 3usize as *mut c_void,
            flags: sys::BLE_GATT_CHR_F_READ as u16,
            ..Default::default()
        },
        sys::ble_gatt_chr_def::default(),
    ];
    let fdfa_chrs = vec![
        sys::ble_gatt_chr_def {
            uuid: &ffe8.u,
            access_cb: Some(tandem_unused_access),
            flags: (sys::BLE_GATT_CHR_F_WRITE | sys::BLE_GATT_CHR_F_NOTIFY) as u16,
            val_handle: std::ptr::addr_of_mut!(TANDEM_FFE8_HANDLE),
            ..Default::default()
        },
        sys::ble_gatt_chr_def {
            uuid: &ffe7.u,
            access_cb: Some(tandem_unused_access),
            flags: sys::BLE_GATT_CHR_F_WRITE as u16,
            ..Default::default()
        },
        sys::ble_gatt_chr_def::default(),
    ];
    leak_svcs(vec![
        sys::ble_gatt_svc_def {
            type_: sys::BLE_GATT_SVC_TYPE_PRIMARY as u8,
            uuid: &DIS_SVC_UUID.u,
            characteristics: leak_chrs(dis_chrs),
            ..Default::default()
        },
        sys::ble_gatt_svc_def {
            type_: sys::BLE_GATT_SVC_TYPE_PRIMARY as u8,
            uuid: &TANDEM_SVC_UUID.u,
            characteristics: leak_chrs(chrs),
            ..Default::default()
        },
        sys::ble_gatt_svc_def {
            type_: sys::BLE_GATT_SVC_TYPE_PRIMARY as u8,
            uuid: &TANDEM_FDFA_UUID.u,
            characteristics: leak_chrs(fdfa_chrs),
            ..Default::default()
        },
        sys::ble_gatt_svc_def::default(),
    ])
}

#[cfg(feature = "pump-dana")]
fn build_dana_services() -> *const sys::ble_gatt_svc_def {
    let chrs = vec![
        sys::ble_gatt_chr_def {
            uuid: &DANA_NOTIFY_UUID.u,
            access_cb: Some(dana_notify_access),
            flags: (sys::BLE_GATT_CHR_F_READ | sys::BLE_GATT_CHR_F_NOTIFY) as u16,
            val_handle: std::ptr::addr_of_mut!(DANA_NOTIFY_HANDLE),
            ..Default::default()
        },
        sys::ble_gatt_chr_def {
            uuid: &DANA_WRITE_UUID.u,
            access_cb: Some(dana_write_access),
            flags: (sys::BLE_GATT_CHR_F_WRITE | sys::BLE_GATT_CHR_F_WRITE_NO_RSP) as u16,
            val_handle: std::ptr::addr_of_mut!(DANA_WRITE_HANDLE),
            ..Default::default()
        },
        sys::ble_gatt_chr_def::default(),
    ];
    leak_svcs(vec![
        sys::ble_gatt_svc_def {
            type_: sys::BLE_GATT_SVC_TYPE_PRIMARY as u8,
            uuid: &DANA_SVC_UUID.u,
            characteristics: leak_chrs(chrs),
            ..Default::default()
        },
        sys::ble_gatt_svc_def::default(),
    ])
}

#[cfg(any(feature = "cgm-dexcom", feature = "cgm-air"))]
fn build_cgm_services() -> *const sys::ble_gatt_svc_def {
    let chrs = vec![
        sys::ble_gatt_chr_def {
            uuid: &DEX_CHR_UUID[0].u,
            access_cb: Some(dex_access),
            arg: 0usize as *mut c_void,
            flags: (sys::BLE_GATT_CHR_F_READ | sys::BLE_GATT_CHR_F_NOTIFY) as u16,
            val_handle: unsafe { std::ptr::addr_of_mut!(DEX_HANDLE[0]) },
            ..Default::default()
        },
        sys::ble_gatt_chr_def {
            uuid: &DEX_CHR_UUID[1].u,
            access_cb: Some(dex_access),
            arg: 1usize as *mut c_void,
            flags: (sys::BLE_GATT_CHR_F_WRITE
                | sys::BLE_GATT_CHR_F_NOTIFY
                | sys::BLE_GATT_CHR_F_INDICATE) as u16,
            val_handle: unsafe { std::ptr::addr_of_mut!(DEX_HANDLE[1]) },
            ..Default::default()
        },
        sys::ble_gatt_chr_def {
            uuid: &DEX_CHR_UUID[2].u,
            access_cb: Some(dex_access),
            arg: 2usize as *mut c_void,
            flags: (sys::BLE_GATT_CHR_F_READ
                | sys::BLE_GATT_CHR_F_WRITE
                | sys::BLE_GATT_CHR_F_NOTIFY
                | sys::BLE_GATT_CHR_F_INDICATE) as u16,
            val_handle: unsafe { std::ptr::addr_of_mut!(DEX_HANDLE[2]) },
            ..Default::default()
        },
        sys::ble_gatt_chr_def {
            uuid: &DEX_CHR_UUID[3].u,
            access_cb: Some(dex_access),
            arg: 3usize as *mut c_void,
            flags: (sys::BLE_GATT_CHR_F_READ
                | sys::BLE_GATT_CHR_F_WRITE
                | sys::BLE_GATT_CHR_F_NOTIFY) as u16,
            val_handle: unsafe { std::ptr::addr_of_mut!(DEX_HANDLE[3]) },
            ..Default::default()
        },
        sys::ble_gatt_chr_def::default(),
    ];
    leak_svcs(vec![
        sys::ble_gatt_svc_def {
            type_: sys::BLE_GATT_SVC_TYPE_PRIMARY as u8,
            uuid: &DEX_SVC_UUID.u,
            characteristics: leak_chrs(chrs),
            ..Default::default()
        },
        sys::ble_gatt_svc_def::default(),
    ])
}

#[cfg(feature = "cgm-air")]
fn build_air_services() -> *const sys::ble_gatt_svc_def {
    let air_read = sys::BLE_GATT_CHR_F_READ as u16;
    let air_open = (sys::BLE_GATT_CHR_F_WRITE
        | sys::BLE_GATT_CHR_F_WRITE_NO_RSP
        | sys::BLE_GATT_CHR_F_NOTIFY) as u16;
    // ESP-IDF v5.5 NimBLE headers omit BLE_GATT_CHR_F_NOTIFY_INDICATE_{ENC,AUTHEN};
    // keep WRITE_ENC | WRITE_AUTHEN to require an authenticated bond for writes.
    let air_secure =
        air_open | (sys::BLE_GATT_CHR_F_WRITE_ENC | sys::BLE_GATT_CHR_F_WRITE_AUTHEN) as u16;

    let chr = |idx: usize, fl: u16| sys::ble_gatt_chr_def {
        uuid: &AIR_CHR_UUID[idx].u,
        access_cb: Some(air_access),
        arg: idx as *mut c_void,
        flags: fl,
        val_handle: unsafe { std::ptr::addr_of_mut!(AIR_HANDLE[idx]) },
        ..Default::default()
    };

    let info_chrs = vec![
        chr(0, air_read),
        chr(1, air_read),
        chr(2, air_read),
        chr(3, air_read),
        chr(4, air_read),
        chr(5, air_read),
        chr(6, air_read),
        sys::ble_gatt_chr_def::default(),
    ];
    let scan_chrs = vec![chr(7, air_secure), sys::ble_gatt_chr_def::default()];
    let ctl_chrs = vec![
        chr(8, air_secure),
        chr(9, air_open),
        sys::ble_gatt_chr_def::default(),
    ];
    leak_svcs(vec![
        sys::ble_gatt_svc_def {
            type_: sys::BLE_GATT_SVC_TYPE_PRIMARY as u8,
            uuid: &AIR_SVC_INFO.u,
            characteristics: leak_chrs(info_chrs),
            ..Default::default()
        },
        sys::ble_gatt_svc_def {
            type_: sys::BLE_GATT_SVC_TYPE_PRIMARY as u8,
            uuid: &AIR_SVC_SCAN.u,
            characteristics: leak_chrs(scan_chrs),
            ..Default::default()
        },
        sys::ble_gatt_svc_def {
            type_: sys::BLE_GATT_SVC_TYPE_PRIMARY as u8,
            uuid: &AIR_SVC_CTL.u,
            characteristics: leak_chrs(ctl_chrs),
            ..Default::default()
        },
        sys::ble_gatt_svc_def::default(),
    ])
}

// ---- advertising -------------------------------------------------------------

unsafe fn adv_stop(instance: u8, why: &str) {
    if sys::ble_gap_ext_adv_active(instance) != 0 {
        let rc = sys::ble_gap_ext_adv_stop(instance);
        log::info!(
            "ble: advertising set {instance} ({}) off, {why}{}",
            set_name(instance),
            if rc != 0 { " (stop failed)" } else { "" }
        );
    }
}

unsafe fn adv_start(
    instance: u8,
    fields: &sys::ble_hs_adv_fields,
    rsp: &sys::ble_hs_adv_fields,
    addr: Option<[u8; 6]>,
    cb: sys::ble_gap_event_fn,
) {
    if sys::ble_gap_ext_adv_active(instance) != 0 {
        let _ = sys::ble_gap_ext_adv_stop(instance);
    }
    let mut params = sys::ble_gap_ext_adv_params::default();
    params.set_connectable(1);
    params.set_scannable(1);
    params.set_legacy_pdu(1);
    params.itvl_min = 0x00f4;
    params.itvl_max = 0x00f4;
    params.channel_map = 0x07;
    params.own_addr_type = if addr.is_some() {
        sys::BLE_OWN_ADDR_RANDOM as u8
    } else {
        OWN_ADDR_TYPE.load(Ordering::Relaxed)
    };
    params.primary_phy = sys::BLE_HCI_LE_PHY_1M as u8;
    params.secondary_phy = sys::BLE_HCI_LE_PHY_1M as u8;
    params.tx_power = 127;
    params.sid = instance;

    let mut rc = sys::ble_gap_ext_adv_configure(
        instance,
        &params,
        std::ptr::null_mut(),
        cb,
        std::ptr::null_mut(),
    );
    if rc == 0 {
        if let Some(val) = addr {
            let a = sys::ble_addr_t {
                type_: sys::BLE_ADDR_RANDOM as u8,
                val,
            };
            rc = sys::ble_gap_ext_adv_set_addr(instance, &a);
        }
    }
    if rc == 0 {
        let d = sys::os_msys_get_pkthdr(sys::BLE_HS_ADV_MAX_SZ as u16, 0);
        if d.is_null() {
            rc = sys::BLE_HS_ENOMEM as c_int;
        } else {
            rc = sys::ble_hs_adv_set_fields_mbuf(fields, d);
            if rc == 0 {
                rc = sys::ble_gap_ext_adv_set_data(instance, d);
            } else {
                let _ = sys::os_mbuf_free_chain(d);
            }
        }
    }
    if rc == 0 {
        let d = sys::os_msys_get_pkthdr(sys::BLE_HS_ADV_MAX_SZ as u16, 0);
        if d.is_null() {
            rc = sys::BLE_HS_ENOMEM as c_int;
        } else {
            rc = sys::ble_hs_adv_set_fields_mbuf(rsp, d);
            if rc == 0 {
                rc = sys::ble_gap_ext_adv_rsp_set_data(instance, d);
            } else {
                let _ = sys::os_mbuf_free_chain(d);
            }
        }
    }
    if rc == 0 {
        rc = sys::ble_gap_ext_adv_start(instance, 0, 0);
    }
    if rc != 0 {
        log::error!("ble: could not advertise (set {instance}): {rc}");
    } else if let Some(a) = addr {
        log::info!(
            "ble: advertising set {instance} ({}) on, from {:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
            set_name(instance),
            a[5], a[4], a[3], a[2], a[1], a[0]
        );
    } else {
        log::info!(
            "ble: advertising set {instance} ({}) on, from board address",
            set_name(instance)
        );
    }
}

fn pod_advertise_now() {
    if !SYNCED.load(Ordering::Relaxed) || POD_CONN.load(Ordering::Relaxed) != CONN_NONE {
        return;
    }
    let mut fields = sys::ble_hs_adv_fields::default();
    fields.flags = (sys::BLE_HS_ADV_F_DISC_GEN | sys::BLE_HS_ADV_F_BREDR_UNSUP) as u8;

    if YPSO_MODE.load(Ordering::Relaxed) {
        let name = ADV.lock().unwrap().ypso_name.clone();
        fields.name = name.as_ptr();
        fields.name_len = name.len() as u8;
        fields.set_name_is_complete(1);
        let mut rsp = sys::ble_hs_adv_fields::default();
        rsp.name = name.as_ptr();
        rsp.name_len = name.len() as u8;
        rsp.set_name_is_complete(1);
        unsafe { adv_start(POD_INSTANCE, &fields, &rsp, None, Some(pod_gap_event)) };
        return;
    }

    #[cfg(feature = "pump-dash")]
    {
        let (ptype, adv_id, adv_pdm_id, fault, alerts) = {
            let st = ADV.lock().unwrap();
            (
                st.pod_type,
                st.adv_id,
                st.adv_pdm_id,
                st.adv_fault,
                st.adv_alerts,
            )
        };
        let mut uuids16 = [sys::ble_uuid16_t::default(); 9];
        let o5_uuid: sys::ble_uuid128_t;
        if ptype == DashPodType::O5 as u8 {
            o5_uuid = uuid128(dash_o5_advertised_uuid(adv_pdm_id.as_ref()));
            fields.uuids128 = &o5_uuid;
            fields.num_uuids128 = 1;
            fields.set_uuids128_is_complete(1);
        } else {
            let svc = dash_advertised_services(adv_id.as_ref(), fault, alerts);
            for i in 0..9 {
                uuids16[i] = uuid16(svc[i]);
            }
            fields.uuids16 = uuids16.as_ptr();
            fields.num_uuids16 = 9;
            fields.set_uuids16_is_complete(1);
        }
        let mut rsp = sys::ble_hs_adv_fields::default();
        rsp.name = DASH_ADVERTISED_NAME.as_ptr();
        rsp.name_len = DASH_ADVERTISED_NAME.len() as u8;
        rsp.set_name_is_complete(1);
        unsafe { adv_start(POD_INSTANCE, &fields, &rsp, None, Some(pod_gap_event)) };
    }
}

fn cgm_advertise_now() {
    let (on, kind, name, addr) = {
        let st = ADV.lock().unwrap();
        (st.cgm_on, st.cgm_kind, st.cgm_name.clone(), st.cgm_addr)
    };
    if !SYNCED.load(Ordering::Relaxed)
        || (kind != CgmAdvKind::Air && CGM_CONNS[0].load(Ordering::Relaxed) != CONN_NONE)
    {
        return;
    }
    if !on {
        unsafe { adv_stop(CGM_INSTANCE, "not wanted now") };
        return;
    }
    #[cfg(feature = "cgm-eversense")]
    if kind == CgmAdvKind::E3 {
        // Flags take 3 advertisement bytes and the service UUID 18, so the ten
        // left hold the name ("D" and the serial) only when it is eight long;
        // the scan response always carries it.
        const ADV_MAX: usize = 31;
        const FLAGS: usize = 3;
        const UUID128: usize = 18;
        let mut fields = sys::ble_hs_adv_fields::default();
        fields.flags = (sys::BLE_HS_ADV_F_DISC_GEN | sys::BLE_HS_ADV_F_BREDR_UNSUP) as u8;
        fields.uuids128 = &E3_SVC_UUID;
        fields.num_uuids128 = 1;
        fields.set_uuids128_is_complete(1);
        if FLAGS + UUID128 + 2 + name.len() <= ADV_MAX {
            fields.name = name.as_ptr();
            fields.name_len = name.len() as u8;
            fields.set_name_is_complete(1);
        }
        let mut rsp = sys::ble_hs_adv_fields::default();
        rsp.name = name.as_ptr();
        rsp.name_len = name.len() as u8;
        rsp.set_name_is_complete(1);
        unsafe { adv_start(CGM_INSTANCE, &fields, &rsp, Some(addr), Some(cgm_gap_event)) };
        return;
    }
    if kind == CgmAdvKind::Air {
        let mut fields = sys::ble_hs_adv_fields::default();
        fields.flags = (sys::BLE_HS_ADV_F_DISC_GEN | sys::BLE_HS_ADV_F_BREDR_UNSUP) as u8;
        fields.uuids128 = &AIR_SVC_SCAN;
        fields.num_uuids128 = 1;
        fields.set_uuids128_is_complete(1);
        let mut rsp = sys::ble_hs_adv_fields::default();
        rsp.name = name.as_ptr();
        rsp.name_len = name.len() as u8;
        rsp.set_name_is_complete(1);
        unsafe { adv_start(CGM_INSTANCE, &fields, &rsp, Some(addr), Some(cgm_gap_event)) };
        return;
    }
    let mut fields = sys::ble_hs_adv_fields::default();
    fields.flags = (sys::BLE_HS_ADV_F_DISC_GEN | sys::BLE_HS_ADV_F_BREDR_UNSUP) as u8;
    fields.uuids16 = &DEX_ADV_UUID;
    fields.num_uuids16 = 1;
    fields.set_uuids16_is_complete(1);
    fields.name = name.as_ptr();
    fields.name_len = name.len() as u8;
    fields.set_name_is_complete(1);
    let mut rsp = sys::ble_hs_adv_fields::default();
    rsp.name = name.as_ptr();
    rsp.name_len = name.len() as u8;
    rsp.set_name_is_complete(1);
    unsafe { adv_start(CGM_INSTANCE, &fields, &rsp, Some(addr), Some(cgm_gap_event)) };
}

fn medtrum_advertise_now() {
    if !SYNCED.load(Ordering::Relaxed) || MEDTRUM_CONN.load(Ordering::Relaxed) != CONN_NONE {
        return;
    }
    let (on, sn) = {
        let st = ADV.lock().unwrap();
        (st.medtrum_on, st.medtrum_sn)
    };
    if !on {
        unsafe { adv_stop(POD_INSTANCE, "not wanted now") };
        return;
    }
    let mfg = [0x81u8, 0x47, sn[0], sn[1], sn[2], sn[3], 0x01, 0x01];
    let mut fields = sys::ble_hs_adv_fields::default();
    fields.flags = (sys::BLE_HS_ADV_F_DISC_GEN | sys::BLE_HS_ADV_F_BREDR_UNSUP) as u8;
    fields.name = b"MT".as_ptr();
    fields.name_len = 2;
    fields.set_name_is_complete(1);
    fields.mfg_data = mfg.as_ptr();
    fields.mfg_data_len = mfg.len() as u8;
    let mut rsp = sys::ble_hs_adv_fields::default();
    rsp.name = b"MT".as_ptr();
    rsp.name_len = 2;
    rsp.set_name_is_complete(1);
    unsafe { adv_start(POD_INSTANCE, &fields, &rsp, None, Some(medtrum_gap_event)) };
}

#[cfg(feature = "pump-tandem")]
fn tandem_advertise_now() {
    if !SYNCED.load(Ordering::Relaxed) || TANDEM_CONN.load(Ordering::Relaxed) != CONN_NONE {
        return;
    }
    let (set, state_u8, name) = {
        let st = ADV.lock().unwrap();
        (st.tandem_set, st.tandem_state, st.tandem_name.clone())
    };
    if !set {
        return;
    }
    let state = TdPairingState::from_u8(state_u8).unwrap_or(TdPairingState::PairStep1);
    let md = td_manufacturer_data(state);
    let mfg = [0x9du8, 0x05, md[0], md[1], md[2]];
    let mut fields = sys::ble_hs_adv_fields::default();
    let disc = if state == TdPairingState::NotDiscoverable {
        0
    } else {
        sys::BLE_HS_ADV_F_DISC_GEN
    };
    fields.flags = (disc | sys::BLE_HS_ADV_F_BREDR_UNSUP) as u8;
    fields.uuids16 = &TANDEM_SVC_UUID;
    fields.num_uuids16 = 1;
    fields.set_uuids16_is_complete(0);
    fields.set_tx_pwr_lvl_is_present(1);
    fields.tx_pwr_lvl = 4;
    fields.mfg_data = mfg.as_ptr();
    fields.mfg_data_len = mfg.len() as u8;
    let mut rsp = sys::ble_hs_adv_fields::default();
    rsp.name = name.as_ptr();
    rsp.name_len = name.len() as u8;
    rsp.set_name_is_complete(1);
    unsafe { adv_start(POD_INSTANCE, &fields, &rsp, None, Some(tandem_gap_event)) };
}

#[cfg(not(feature = "pump-tandem"))]
fn tandem_advertise_now() {}

#[cfg(feature = "pump-dana")]
fn dana_advertise_now() {
    if !SYNCED.load(Ordering::Relaxed) || DANA_CONN.load(Ordering::Relaxed) != CONN_NONE {
        return;
    }
    let name = ADV.lock().unwrap().dana_name.clone();
    if name.is_empty() {
        return;
    }
    let mut fields = sys::ble_hs_adv_fields::default();
    fields.flags = (sys::BLE_HS_ADV_F_DISC_GEN | sys::BLE_HS_ADV_F_BREDR_UNSUP) as u8;
    fields.uuids16 = &DANA_SVC_UUID;
    fields.num_uuids16 = 1;
    fields.set_uuids16_is_complete(1);
    fields.name = name.as_ptr();
    fields.name_len = name.len() as u8;
    fields.set_name_is_complete(1);
    let mut rsp = sys::ble_hs_adv_fields::default();
    rsp.name = name.as_ptr();
    rsp.name_len = name.len() as u8;
    rsp.set_name_is_complete(1);
    unsafe { adv_start(POD_INSTANCE, &fields, &rsp, None, Some(dana_gap_event)) };
}

#[cfg(not(feature = "pump-dana"))]
fn dana_advertise_now() {}

// ---- security & split bond store ---------------------------------------------

unsafe fn security_for(pump_link: bool) {
    if pump_link && DANA_MODE.load(Ordering::Relaxed) {
        sys::ble_hs_cfg.sm_io_cap = sys::BLE_HS_IO_DISPLAY_ONLY as u8;
        sys::ble_hs_cfg.set_sm_mitm(1);
        sys::ble_hs_cfg.sm_our_key_dist =
            (sys::BLE_SM_PAIR_KEY_DIST_ENC | sys::BLE_SM_PAIR_KEY_DIST_ID) as u8;
        sys::ble_hs_cfg.sm_their_key_dist =
            (sys::BLE_SM_PAIR_KEY_DIST_ENC | sys::BLE_SM_PAIR_KEY_DIST_ID) as u8;
        return;
    }
    let display = pump_link && YPSO_MODE.load(Ordering::Relaxed);
    sys::ble_hs_cfg.sm_io_cap = if display {
        sys::BLE_HS_IO_DISPLAY_ONLY as u8
    } else {
        sys::BLE_HS_IO_NO_INPUT_OUTPUT as u8
    };
    sys::ble_hs_cfg.set_sm_mitm(u32::from(display));
    sys::ble_hs_cfg.sm_our_key_dist = if display {
        sys::BLE_SM_PAIR_KEY_DIST_ENC as u8
    } else {
        (sys::BLE_SM_PAIR_KEY_DIST_ENC | sys::BLE_SM_PAIR_KEY_DIST_ID) as u8
    };
    sys::ble_hs_cfg.sm_their_key_dist = if display {
        sys::BLE_SM_PAIR_KEY_DIST_ID as u8
    } else {
        (sys::BLE_SM_PAIR_KEY_DIST_ENC | sys::BLE_SM_PAIR_KEY_DIST_ID) as u8
    };
}

unsafe fn security_air() {
    sys::ble_hs_cfg.sm_io_cap = sys::BLE_HS_IO_DISPLAY_ONLY as u8;
    sys::ble_hs_cfg.set_sm_mitm(1);
    sys::ble_hs_cfg.sm_our_key_dist =
        (sys::BLE_SM_PAIR_KEY_DIST_ENC | sys::BLE_SM_PAIR_KEY_DIST_ID) as u8;
    sys::ble_hs_cfg.sm_their_key_dist =
        (sys::BLE_SM_PAIR_KEY_DIST_ENC | sys::BLE_SM_PAIR_KEY_DIST_ID) as u8;
}

unsafe fn conn_peer(conn: u16, a: &sys::ble_addr_t) -> Option<bool> {
    if conn == CONN_NONE {
        return None;
    }
    let mut d = sys::ble_gap_conn_desc::default();
    if sys::ble_gap_conn_find(conn, &mut d) != 0 {
        return None;
    }
    if addr_cmp(&d.peer_id_addr, a) || addr_cmp(&d.peer_ota_addr, a) {
        Some(d.sec_state.encrypted() != 0)
    } else {
        None
    }
}

unsafe fn for_cgm(a: &sys::ble_addr_t) -> bool {
    let forced = STORE_NS_FORCE.load(Ordering::Relaxed);
    if forced >= 0 {
        return forced == 1;
    }
    let p = conn_peer(POD_CONN.load(Ordering::Relaxed), a)
        .or_else(|| conn_peer(DANA_CONN.load(Ordering::Relaxed), a));
    let c = conn_peer(CGM_CONNS[0].load(Ordering::Relaxed), a)
        .or_else(|| conn_peer(CGM_CONNS[1].load(Ordering::Relaxed), a));
    match (p, c) {
        (Some(pe), Some(ce)) => !ce && pe,
        (_, Some(_)) => true,
        _ => false,
    }
}

fn keyed(t: c_int) -> bool {
    let u = t as u32;
    u == sys::BLE_STORE_OBJ_TYPE_OUR_SEC
        || u == sys::BLE_STORE_OBJ_TYPE_PEER_SEC
        || u == sys::BLE_STORE_OBJ_TYPE_CCCD
}

unsafe fn key_addr_mut(t: c_int, k: &mut sys::ble_store_key) -> &mut sys::ble_addr_t {
    if t as u32 == sys::BLE_STORE_OBJ_TYPE_CCCD {
        &mut k.cccd.peer_addr
    } else {
        &mut k.sec.peer_addr
    }
}

unsafe fn val_addr_mut(t: c_int, v: &mut sys::ble_store_value) -> &mut sys::ble_addr_t {
    if t as u32 == sys::BLE_STORE_OBJ_TYPE_CCCD {
        &mut v.cccd.peer_addr
    } else {
        &mut v.sec.peer_addr
    }
}

extern "C" fn split_read(
    t: c_int,
    key: *const sys::ble_store_key,
    val: *mut sys::ble_store_value,
) -> c_int {
    unsafe {
        if !keyed(t) {
            return ble_store_config_read(t, key, val);
        }
        let mut k = *key;
        let a = key_addr_mut(t, &mut k);
        if !is_addr_any(a) && for_cgm(a) {
            a.type_ |= BOND_CGM_NS;
        }
        let rc = ble_store_config_read(t, &k, val);
        if rc == 0 {
            val_addr_mut(t, &mut *val).type_ &= !BOND_CGM_NS;
        }
        rc
    }
}

extern "C" fn split_write(t: c_int, val: *const sys::ble_store_value) -> c_int {
    unsafe {
        if !keyed(t) {
            return ble_store_config_write(t, val);
        }
        let mut v = *val;
        let a = val_addr_mut(t, &mut v);
        if for_cgm(a) {
            a.type_ |= BOND_CGM_NS;
        }
        ble_store_config_write(t, &v)
    }
}

extern "C" fn split_delete(t: c_int, key: *const sys::ble_store_key) -> c_int {
    unsafe {
        if !keyed(t) {
            return ble_store_config_delete(t, key);
        }
        let mut k = *key;
        let a = key_addr_mut(t, &mut k);
        if !is_addr_any(a) && for_cgm(a) {
            a.type_ |= BOND_CGM_NS;
        }
        ble_store_config_delete(t, &k)
    }
}

unsafe fn link_exists(h: u16) -> bool {
    if h == CONN_NONE {
        return false;
    }
    let mut d = sys::ble_gap_conn_desc::default();
    sys::ble_gap_conn_find(h, &mut d) == 0
}

unsafe fn connect_up(event: &sys::ble_gap_event) -> bool {
    let conn = event.__bindgen_anon_1.connect;
    let st = conn.status;
    if st == 0 {
        return true;
    }
    if st == sys::ble_error_codes_BLE_ERR_CONN_ESTABLISHMENT as c_int
        || st == sys::ble_error_codes_BLE_ERR_CONN_SPVN_TMO as c_int
        || st == sys::ble_error_codes_BLE_ERR_LMP_LL_RSP_TMO as c_int
        || st == hci_err(sys::ble_error_codes_BLE_ERR_CONN_ESTABLISHMENT)
        || st == hci_err(sys::ble_error_codes_BLE_ERR_CONN_SPVN_TMO)
        || st == hci_err(sys::ble_error_codes_BLE_ERR_LMP_LL_RSP_TMO)
        || st == sys::BLE_HS_ETIMEOUT as c_int
        || st == sys::BLE_HS_EAPP as c_int
    {
        return false;
    }
    if !link_exists(conn.conn_handle) {
        return false;
    }
    log::warn!(
        "ble: link {} is up though connect status is {st} (remote features read): kept",
        conn.conn_handle
    );
    true
}

unsafe fn adv_link(event: &sys::ble_gap_event) -> u16 {
    let ac = event.__bindgen_anon_1.adv_complete;
    if ac.reason == 0 && link_exists(ac.conn_handle) {
        ac.conn_handle
    } else {
        CONN_NONE
    }
}

unsafe fn repair_begin(r: &mut RepairState, ns: i32, conn: u16, peer: &sys::ble_addr_t) {
    let mut k: sys::ble_store_key = std::mem::zeroed();
    k.sec.peer_addr = *peer;
    *r = RepairState::empty();
    r.ns = ns;
    STORE_NS_FORCE.store(ns, Ordering::Relaxed);
    r.has_ours = sys::ble_store_read_our_sec(&k.sec, &mut r.ours) == 0;
    r.has_theirs = sys::ble_store_read_peer_sec(&k.sec, &mut r.theirs) == 0;
    let _ = sys::ble_store_util_delete_peer(peer);
    STORE_NS_FORCE.store(-1, Ordering::Relaxed);
    r.held = r.has_ours || r.has_theirs;
    r.conn = conn;
}

unsafe fn repair_end(r: &mut RepairState, conn: u16, ok: bool) -> bool {
    if !r.held || r.conn != conn {
        return false;
    }
    r.held = false;
    if ok {
        return true;
    }
    STORE_NS_FORCE.store(r.ns, Ordering::Relaxed);
    if r.has_ours {
        let _ = sys::ble_store_write_our_sec(&r.ours);
    }
    if r.has_theirs {
        let _ = sys::ble_store_write_peer_sec(&r.theirs);
    }
    STORE_NS_FORCE.store(-1, Ordering::Relaxed);
    if r.has_theirs && r.theirs.irk_present() != 0 {
        let _ = ble_hs_pvcy_add_entry(
            r.theirs.peer_addr.val.as_ptr(),
            r.theirs.peer_addr.type_,
            r.theirs.irk.as_ptr(),
        );
    }
    true
}

unsafe fn ypso_note_peer(conn: u16) {
    let mut d = sys::ble_gap_conn_desc::default();
    if sys::ble_gap_conn_find(conn, &mut d) != 0 || d.sec_state.bonded() == 0 {
        return;
    }
    let raw = store::load_ypso_peers();
    let mut list: Vec<[u8; 7]> = raw
        .chunks_exact(7)
        .take(YPSO_MAX_PEERS)
        .map(|c| c.try_into().unwrap())
        .collect();
    let mut me = [0u8; 7];
    me[0] = d.peer_id_addr.type_;
    me[1..].copy_from_slice(&d.peer_id_addr.val);
    list.retain(|item| item != &me);
    list.push(me);
    while list.len() > YPSO_MAX_PEERS {
        let oldest = list.remove(0);
        let old = sys::ble_addr_t {
            type_: oldest[0],
            val: oldest[1..].try_into().unwrap(),
        };
        STORE_NS_FORCE.store(0, Ordering::Relaxed);
        let _ = sys::ble_store_util_delete_peer(&old);
        STORE_NS_FORCE.store(-1, Ordering::Relaxed);
        log::info!("ble: sixth YpsoPump peer bonded; oldest bond forgotten");
    }
    let flat: Vec<u8> = list.iter().flat_map(|x| x.iter().copied()).collect();
    store::save_ypso_peers(&flat);
    log::info!(
        "ble: YpsoPump bonded devices: {} of {YPSO_MAX_PEERS}",
        list.len()
    );
}

unsafe fn restore_cgm_irks() {
    let mut all = [BondIrk::default(); MAX_BONDS];
    let mut pick = [BondIrk::default(); MAX_BONDS];
    let mut n = 0usize;
    let mut idx = 0u32;
    while n < MAX_BONDS {
        let mut k: sys::ble_store_key = std::mem::zeroed();
        k.sec.peer_addr = BLE_ADDR_ANY;
        k.sec.idx = idx as u8;
        let mut v: sys::ble_store_value = std::mem::zeroed();
        if ble_store_config_read(sys::BLE_STORE_OBJ_TYPE_PEER_SEC as c_int, &k, &mut v) != 0 {
            break;
        }
        all[n] = BondIrk {
            addr: BondAddr {
                addr_type: v.sec.peer_addr.type_,
                val: v.sec.peer_addr.val,
            },
            irk_present: v.sec.irk_present() != 0,
            irk: v.sec.irk,
        };
        n += 1;
        idx += 1;
    }
    let m = bond_cgm_irks(&all[..n], &mut pick);
    let mut ok = 0usize;
    for item in &pick[..m] {
        if ble_hs_pvcy_add_entry(
            item.addr.val.as_ptr(),
            item.addr.addr_type,
            item.irk.as_ptr(),
        ) == 0
        {
            ok += 1;
        }
    }
    if m > 0 {
        log::info!("ble: CGM bonds: {ok} of {m} IRKs restored to controller");
    }
}

unsafe fn drop_stale_local_irk() {
    let mut mac = [0u8; 6];
    if sys::esp_read_mac(mac.as_mut_ptr(), sys::esp_mac_type_t_ESP_MAC_BT) != sys::ESP_OK {
        return;
    }
    let ns = CString::new("nimble_bond").unwrap();
    let mut h: sys::nvs_handle_t = 0;
    if sys::nvs_open(ns.as_ptr(), sys::nvs_open_mode_t_NVS_READWRITE, &mut h) != sys::ESP_OK {
        return;
    }
    let key = CString::new("local_irk_1").unwrap();
    let mut v: sys::ble_store_value_local_irk = std::mem::zeroed();
    let mut len = std::mem::size_of::<sys::ble_store_value_local_irk>();
    if sys::nvs_get_blob(h, key.as_ptr(), &mut v as *mut _ as *mut c_void, &mut len) == sys::ESP_OK
        && len == std::mem::size_of::<sys::ble_store_value_local_irk>()
    {
        let same = (0..6).all(|i| v.addr.val[i] == mac[5 - i]);
        if !same {
            let _ = sys::nvs_erase_key(h, key.as_ptr());
            let _ = sys::nvs_commit(h);
            log::info!("ble: dropped stale local IRK for previous Bluetooth address");
        }
    }
    sys::nvs_close(h);
}

// ---- GAP event handlers ------------------------------------------------------

unsafe fn pod_link_up(h: u16) {
    if POD_CONN.load(Ordering::Relaxed) == h || !link_exists(h) {
        return;
    }
    POD_CONN.store(h, Ordering::Relaxed);
    security_for(true);
    let is_ypso = YPSO_MODE.load(Ordering::Relaxed);
    log::info!(
        "ble: phone connected to {}",
        if is_ypso { "YpsoPump" } else { "pod" }
    );
    if is_ypso {
        #[cfg(feature = "pump-ypso")]
        crate::ypso_app::on_connect();
    } else {
        #[cfg(feature = "pump-dash")]
        POD_EVENTS.push(DashEv::empty(DashEvType::Connected), "pod");
    }
}

extern "C" fn pod_gap_event(event: *mut sys::ble_gap_event, _arg: *mut c_void) -> c_int {
    unsafe {
        let ev = &*event;
        match ev.type_ as u32 {
            sys::BLE_GAP_EVENT_CONNECT => {
                let c = ev.__bindgen_anon_1.connect;
                if connect_up(ev) {
                    pod_link_up(c.conn_handle);
                } else if POD_CONN.load(Ordering::Relaxed) != c.conn_handle {
                    pod_advertise_now();
                }
            }
            sys::BLE_GAP_EVENT_DISCONNECT => {
                let d = ev.__bindgen_anon_1.disconnect;
                log::info!("ble: pump disconnected (reason 0x{:x})", d.reason);
                let _ = repair_end(
                    &mut *std::ptr::addr_of_mut!(PUMP_REPAIR),
                    d.conn.conn_handle,
                    false,
                );
                POD_CONN.store(CONN_NONE, Ordering::Relaxed);
                PASSKEY_SHOWN.store(-1, Ordering::Relaxed);
                if YPSO_MODE.load(Ordering::Relaxed) {
                    #[cfg(feature = "pump-ypso")]
                    crate::ypso_app::on_disconnect();
                } else {
                    #[cfg(feature = "pump-dash")]
                    POD_EVENTS.push(DashEv::empty(DashEvType::Disconnected), "pod");
                }
                pod_advertise_now();
            }
            sys::BLE_GAP_EVENT_ADV_COMPLETE => {
                let h = adv_link(ev);
                if h != CONN_NONE {
                    pod_link_up(h);
                }
                let reason = ev.__bindgen_anon_1.adv_complete.reason;
                let restart = ADV.lock().unwrap().pump_watch.ended(reason);
                if restart && POD_CONN.load(Ordering::Relaxed) == CONN_NONE {
                    pod_advertise_now();
                }
            }
            sys::BLE_GAP_EVENT_MTU => {
                log::info!("ble: pump MTU {}", ev.__bindgen_anon_1.mtu.value);
            }
            sys::BLE_GAP_EVENT_ENC_CHANGE => {
                let ec = ev.__bindgen_anon_1.enc_change;
                PASSKEY_SHOWN.store(-1, Ordering::Relaxed);
                let _ = repair_end(
                    &mut *std::ptr::addr_of_mut!(PUMP_REPAIR),
                    ec.conn_handle,
                    ec.status == 0,
                );
                if YPSO_MODE.load(Ordering::Relaxed) && ec.status == 0 {
                    ypso_note_peer(ec.conn_handle);
                }
            }
            sys::BLE_GAP_EVENT_PASSKEY_ACTION => {
                let pk = ev.__bindgen_anon_1.passkey;
                if pk.params.action as u32 == sys::BLE_SM_IOACT_DISP {
                    let pin = json_util::random_u32() % 1_000_000;
                    PASSKEY_SHOWN.store(pin as i32, Ordering::Relaxed);
                    log::warn!("ble: pairing passkey {pin:06}: enter on phone");
                    let io = sys::ble_sm_io {
                        action: sys::BLE_SM_IOACT_DISP as u8,
                        __bindgen_anon_1: sys::ble_sm_io__bindgen_ty_1 { passkey: pin },
                    };
                    let mut io_mut = io;
                    let _ = sys::ble_sm_inject_io(pk.conn_handle, &mut io_mut);
                }
            }
            sys::BLE_GAP_EVENT_REPEAT_PAIRING => {
                let rp = ev.__bindgen_anon_1.repeat_pairing;
                let mut desc = sys::ble_gap_conn_desc::default();
                if sys::ble_gap_conn_find(rp.conn_handle, &mut desc) == 0 {
                    repair_begin(
                        &mut *std::ptr::addr_of_mut!(PUMP_REPAIR),
                        0,
                        rp.conn_handle,
                        &desc.peer_id_addr,
                    );
                }
                return sys::BLE_GAP_REPEAT_PAIRING_RETRY as c_int;
            }
            _ => {}
        }
        0
    }
}

#[cfg(feature = "cgm-air")]
fn air_peer_from(a: &sys::ble_addr_t) -> AirPeer {
    AirPeer {
        kind: a.type_ & 1,
        val: a.val,
    }
}

#[cfg(feature = "cgm-air")]
unsafe fn air_gap_event(ev: &sys::ble_gap_event) {
    match ev.type_ as u32 {
        sys::BLE_GAP_EVENT_PASSKEY_ACTION => {
            let pk = ev.__bindgen_anon_1.passkey;
            let slot = cgm_slot(pk.conn_handle);
            if slot >= 0 && pk.params.action as u32 == sys::BLE_SM_IOACT_DISP {
                if let Some(pin) = crate::cgm_app::air_may_pair(slot as usize) {
                    log::warn!("ble: CareSens Air pairing PIN {pin:06}");
                    let mut io = sys::ble_sm_io {
                        action: sys::BLE_SM_IOACT_DISP as u8,
                        __bindgen_anon_1: sys::ble_sm_io__bindgen_ty_1 { passkey: pin },
                    };
                    let _ = sys::ble_sm_inject_io(pk.conn_handle, &mut io);
                } else {
                    log::warn!("ble: CareSens Air pairing refused by bond slot rules");
                    let _ = sys::ble_gap_terminate(
                        pk.conn_handle,
                        sys::ble_error_codes_BLE_ERR_AUTH_FAIL as u8,
                    );
                }
            }
        }
        sys::BLE_GAP_EVENT_ENC_CHANGE => {
            let ec = ev.__bindgen_anon_1.enc_change;
            let slot = cgm_slot(ec.conn_handle);
            if slot < 0 {
                return;
            }
            if ec.status != 0 {
                let _ = repair_end(
                    &mut *std::ptr::addr_of_mut!(CGM_REPAIR),
                    ec.conn_handle,
                    false,
                );
            } else {
                let mut d = sys::ble_gap_conn_desc::default();
                if sys::ble_gap_conn_find(ec.conn_handle, &mut d) == 0 {
                    let id = air_peer_from(&d.peer_id_addr);
                    let kept = crate::cgm_app::air_on_encrypted(
                        slot as usize,
                        &id,
                        d.sec_state.authenticated() != 0,
                    );
                    let _ = repair_end(
                        &mut *std::ptr::addr_of_mut!(CGM_REPAIR),
                        ec.conn_handle,
                        kept,
                    );
                }
            }
        }
        sys::BLE_GAP_EVENT_MTU => {
            let m = ev.__bindgen_anon_1.mtu;
            let slot = cgm_slot(m.conn_handle);
            if slot >= 0 {
                crate::cgm_app::air_on_mtu(slot as usize, m.value);
            }
        }
        sys::BLE_GAP_EVENT_SUBSCRIBE => {
            let sub = ev.__bindgen_anon_1.subscribe;
            let slot = cgm_slot(sub.conn_handle);
            if slot >= 0 {
                let on = sub.cur_notify() != 0 || sub.cur_indicate() != 0;
                for c in 0..10usize {
                    if sub.attr_handle == AIR_HANDLE[c] {
                        let chr = match c {
                            0 => AirChr::Info1,
                            1 => AirChr::Model,
                            2 => AirChr::Serial,
                            3 => AirChr::Fw,
                            4 => AirChr::Hw,
                            5 => AirChr::Sw,
                            6 => AirChr::Manufacturer,
                            7 => AirChr::Records,
                            8 => AirChr::Control,
                            _ => AirChr::Handshake,
                        };
                        crate::cgm_app::air_on_subscribe(slot as usize, chr, on);
                    }
                }
            }
        }
        _ => {}
    }
}

// Which CGM owns the second advertising set.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CgmLink {
    Dexcom,
    Air,
    E3,
}

fn cgm_link_kind() -> CgmLink {
    #[cfg(feature = "cgm-eversense")]
    if crate::eversense_app::is_active() {
        return CgmLink::E3;
    }
    if crate::cgm_app::is_air() {
        CgmLink::Air
    } else {
        CgmLink::Dexcom
    }
}

unsafe fn cgm_link_up(h: u16, link: CgmLink) {
    if cgm_slot(h) >= 0 || !link_exists(h) {
        return;
    }
    let max_slots = if link == CgmLink::Air { AIR_CONNS } else { 1 };
    let mut slot = None;
    for i in 0..max_slots {
        if CGM_CONNS[i].load(Ordering::Relaxed) == CONN_NONE {
            slot = Some(i);
            break;
        }
    }
    let Some(slot) = slot else {
        let _ = sys::ble_gap_terminate(h, sys::ble_error_codes_BLE_ERR_REM_USER_CONN_TERM as u8);
        return;
    };
    CGM_CONNS[slot].store(h, Ordering::Relaxed);
    if link == CgmLink::Air {
        #[cfg(feature = "cgm-air")]
        {
            security_air();
            let mut d = sys::ble_gap_conn_desc::default();
            let found = sys::ble_gap_conn_find(h, &mut d) == 0;
            let p = if found {
                air_peer_from(&d.peer_ota_addr)
            } else {
                AirPeer::default()
            };
            if !crate::cgm_app::air_on_connect(slot, &p) {
                let _ = sys::ble_gap_terminate(
                    h,
                    sys::ble_error_codes_BLE_ERR_REM_USER_CONN_TERM as u8,
                );
            } else if found && !addr_cmp(&d.peer_id_addr, &d.peer_ota_addr) {
                let id = air_peer_from(&d.peer_id_addr);
                crate::cgm_app::air_on_identity(slot, &id);
            }
        }
        return;
    }
    if link == CgmLink::E3 {
        #[cfg(feature = "cgm-eversense")]
        crate::eversense_app::on_connect();
        return;
    }
    security_for(false);
    #[cfg(any(feature = "cgm-dexcom", feature = "cgm-air"))]
    crate::cgm_app::on_connect();
}

extern "C" fn cgm_gap_event(event: *mut sys::ble_gap_event, _arg: *mut c_void) -> c_int {
    unsafe {
        let ev = &*event;
        let link = cgm_link_kind();
        let air = link == CgmLink::Air;
        match ev.type_ as u32 {
            sys::BLE_GAP_EVENT_CONNECT => {
                let c = ev.__bindgen_anon_1.connect;
                if connect_up(ev) {
                    cgm_link_up(c.conn_handle, link);
                } else if cgm_slot(c.conn_handle) < 0 {
                    cgm_advertise_now();
                }
            }
            sys::BLE_GAP_EVENT_ENC_CHANGE =>
            {
                #[cfg(feature = "cgm-air")]
                if air {
                    air_gap_event(ev);
                }
            }
            sys::BLE_GAP_EVENT_REPEAT_PAIRING => {
                let rp = ev.__bindgen_anon_1.repeat_pairing;
                #[cfg(feature = "cgm-air")]
                {
                    let rs = cgm_slot(rp.conn_handle);
                    if air && rs >= 0 && !crate::cgm_app::air_pair_allowed(rs as usize) {
                        let _ = sys::ble_gap_terminate(
                            rp.conn_handle,
                            sys::ble_error_codes_BLE_ERR_AUTH_FAIL as u8,
                        );
                        return sys::BLE_GAP_REPEAT_PAIRING_IGNORE as c_int;
                    }
                }
                let mut desc = sys::ble_gap_conn_desc::default();
                if sys::ble_gap_conn_find(rp.conn_handle, &mut desc) == 0 {
                    repair_begin(
                        &mut *std::ptr::addr_of_mut!(CGM_REPAIR),
                        1,
                        rp.conn_handle,
                        &desc.peer_id_addr,
                    );
                }
                return sys::BLE_GAP_REPEAT_PAIRING_RETRY as c_int;
            }
            sys::BLE_GAP_EVENT_ADV_COMPLETE => {
                let h = adv_link(ev);
                if h != CONN_NONE {
                    cgm_link_up(h, link);
                }
                let reason = ev.__bindgen_anon_1.adv_complete.reason;
                let restart = ADV.lock().unwrap().cgm_watch.ended(reason);
                if restart {
                    cgm_advertise_now();
                }
            }
            sys::BLE_GAP_EVENT_DISCONNECT => {
                let d = ev.__bindgen_anon_1.disconnect;
                let slot = cgm_slot(d.conn.conn_handle);
                let _ = repair_end(
                    &mut *std::ptr::addr_of_mut!(CGM_REPAIR),
                    d.conn.conn_handle,
                    false,
                );
                if slot >= 0 {
                    CGM_CONNS[slot as usize].store(CONN_NONE, Ordering::Relaxed);
                }
                if air {
                    #[cfg(feature = "cgm-air")]
                    if slot >= 0 {
                        crate::cgm_app::air_on_disconnect(slot as usize);
                    }
                } else if link == CgmLink::E3 {
                    #[cfg(feature = "cgm-eversense")]
                    crate::eversense_app::on_disconnect();
                } else {
                    #[cfg(any(feature = "cgm-dexcom", feature = "cgm-air"))]
                    crate::cgm_app::on_disconnect();
                }
            }
            sys::BLE_GAP_EVENT_SUBSCRIBE => {
                #[cfg(feature = "cgm-air")]
                if air {
                    air_gap_event(ev);
                    return 0;
                }
                #[cfg(feature = "cgm-eversense")]
                if link == CgmLink::E3 {
                    let sub = ev.__bindgen_anon_1.subscribe;
                    if sub.attr_handle == E3_RSP_HANDLE {
                        crate::eversense_app::on_subscribe(sub.cur_notify() != 0);
                    }
                    return 0;
                }
                #[cfg(any(feature = "cgm-dexcom", feature = "cgm-air"))]
                {
                    let sub = ev.__bindgen_anon_1.subscribe;
                    let on = sub.cur_notify() != 0 || sub.cur_indicate() != 0;
                    for (c, chr) in [
                        CgmChr::Comm,
                        CgmChr::Control,
                        CgmChr::Auth,
                        CgmChr::Backfill,
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        if sub.attr_handle == DEX_HANDLE[c] {
                            crate::cgm_app::on_subscribe(chr, on);
                        }
                    }
                }
            }
            sys::BLE_GAP_EVENT_MTU => {
                #[cfg(feature = "cgm-air")]
                if air {
                    air_gap_event(ev);
                }
                #[cfg(feature = "cgm-eversense")]
                if link == CgmLink::E3 {
                    let m = ev.__bindgen_anon_1.mtu;
                    if cgm_slot(m.conn_handle) == 0 {
                        crate::eversense_app::set_mtu(m.value);
                    }
                }
            }
            sys::BLE_GAP_EVENT_PASSKEY_ACTION =>
            {
                #[cfg(feature = "cgm-air")]
                if air {
                    air_gap_event(ev);
                }
            }
            _ => {}
        }
        0
    }
}

extern "C" fn medtrum_gap_event(event: *mut sys::ble_gap_event, _arg: *mut c_void) -> c_int {
    unsafe {
        let ev = &*event;
        match ev.type_ as u32 {
            sys::BLE_GAP_EVENT_CONNECT => {
                let c = ev.__bindgen_anon_1.connect;
                if connect_up(ev) {
                    if MEDTRUM_CONN.load(Ordering::Relaxed) != c.conn_handle
                        && link_exists(c.conn_handle)
                    {
                        MEDTRUM_CONN.store(c.conn_handle, Ordering::Relaxed);
                        #[cfg(feature = "pump-medtrum")]
                        MEDTRUM_EVENTS.push(MedtrumEv::Connected, "Medtrum");
                    }
                } else if MEDTRUM_CONN.load(Ordering::Relaxed) != c.conn_handle {
                    medtrum_advertise_now();
                }
            }
            sys::BLE_GAP_EVENT_DISCONNECT => {
                MEDTRUM_CONN.store(CONN_NONE, Ordering::Relaxed);
                MEDTRUM_STATUS_NOTIFY.store(false, Ordering::Relaxed);
                #[cfg(feature = "pump-medtrum")]
                MEDTRUM_EVENTS.push(MedtrumEv::Disconnected, "Medtrum");
                medtrum_advertise_now();
            }
            sys::BLE_GAP_EVENT_ADV_COMPLETE => {
                let h = adv_link(ev);
                if h != CONN_NONE && MEDTRUM_CONN.load(Ordering::Relaxed) != h {
                    MEDTRUM_CONN.store(h, Ordering::Relaxed);
                    #[cfg(feature = "pump-medtrum")]
                    MEDTRUM_EVENTS.push(MedtrumEv::Connected, "Medtrum");
                }
                let reason = ev.__bindgen_anon_1.adv_complete.reason;
                let restart = ADV.lock().unwrap().pump_watch.ended(reason);
                if restart && MEDTRUM_CONN.load(Ordering::Relaxed) == CONN_NONE {
                    medtrum_advertise_now();
                }
            }
            sys::BLE_GAP_EVENT_SUBSCRIBE => {
                let sub = ev.__bindgen_anon_1.subscribe;
                if sub.attr_handle == MEDTRUM_READ_HANDLE {
                    MEDTRUM_STATUS_NOTIFY.store(
                        sub.cur_notify() != 0 || sub.cur_indicate() != 0,
                        Ordering::Relaxed,
                    );
                }
            }
            _ => {}
        }
        0
    }
}

#[cfg(feature = "pump-tandem")]
extern "C" fn tandem_gap_event(event: *mut sys::ble_gap_event, _arg: *mut c_void) -> c_int {
    unsafe {
        let ev = &*event;
        match ev.type_ as u32 {
            sys::BLE_GAP_EVENT_CONNECT => {
                let c = ev.__bindgen_anon_1.connect;
                if connect_up(ev) {
                    if TANDEM_CONN.load(Ordering::Relaxed) != c.conn_handle
                        && link_exists(c.conn_handle)
                    {
                        TANDEM_CONN.store(c.conn_handle, Ordering::Relaxed);
                        security_for(true);
                        TANDEM_EVENTS.push(
                            TandemEv::Connected {
                                mtu: sys::ble_att_mtu(c.conn_handle),
                            },
                            "Tandem",
                        );
                    }
                } else if TANDEM_CONN.load(Ordering::Relaxed) != c.conn_handle {
                    tandem_advertise_now();
                }
            }
            sys::BLE_GAP_EVENT_DISCONNECT => {
                TANDEM_CONN.store(CONN_NONE, Ordering::Relaxed);
                TANDEM_EVENTS.push(TandemEv::Disconnected, "Tandem");
                tandem_advertise_now();
            }
            sys::BLE_GAP_EVENT_ADV_COMPLETE => {
                let h = adv_link(ev);
                if h != CONN_NONE && TANDEM_CONN.load(Ordering::Relaxed) != h {
                    TANDEM_CONN.store(h, Ordering::Relaxed);
                    security_for(true);
                    TANDEM_EVENTS.push(
                        TandemEv::Connected {
                            mtu: sys::ble_att_mtu(h),
                        },
                        "Tandem",
                    );
                }
                let reason = ev.__bindgen_anon_1.adv_complete.reason;
                let restart = ADV.lock().unwrap().pump_watch.ended(reason);
                if restart && TANDEM_CONN.load(Ordering::Relaxed) == CONN_NONE {
                    tandem_advertise_now();
                }
            }
            sys::BLE_GAP_EVENT_MTU => {
                TANDEM_EVENTS.push(
                    TandemEv::Mtu {
                        mtu: ev.__bindgen_anon_1.mtu.value,
                    },
                    "Tandem",
                );
            }
            sys::BLE_GAP_EVENT_SUBSCRIBE => {
                let sub = ev.__bindgen_anon_1.subscribe;
                let on = sub.cur_notify() != 0 || sub.cur_indicate() != 0;
                for c in 0..TdChr::COUNT {
                    if sub.attr_handle == TANDEM_HANDLE[c] {
                        if let Some(chr) = TdChr::from_u8(c as u8) {
                            TANDEM_EVENTS.push(TandemEv::Subscribe { chr, on }, "Tandem");
                        }
                    }
                }
            }
            sys::BLE_GAP_EVENT_REPEAT_PAIRING => {
                let rp = ev.__bindgen_anon_1.repeat_pairing;
                let mut d = sys::ble_gap_conn_desc::default();
                if sys::ble_gap_conn_find(rp.conn_handle, &mut d) == 0 {
                    let _ = sys::ble_store_util_delete_peer(&d.peer_id_addr);
                }
                return sys::BLE_GAP_REPEAT_PAIRING_RETRY as c_int;
            }
            _ => {}
        }
        0
    }
}

#[cfg(feature = "pump-dana")]
unsafe fn dana_link_up(h: u16) {
    if DANA_CONN.load(Ordering::Relaxed) == h || !link_exists(h) {
        return;
    }
    DANA_CONN.store(h, Ordering::Relaxed);
    security_for(true);
    let _ = sys::ble_gap_security_initiate(h);
    DANA_EVENTS.push(DanaEv::Connected, "Dana-i");
}

#[cfg(feature = "pump-dana")]
extern "C" fn dana_gap_event(event: *mut sys::ble_gap_event, _arg: *mut c_void) -> c_int {
    unsafe {
        let ev = &*event;
        match ev.type_ as u32 {
            sys::BLE_GAP_EVENT_CONNECT => {
                let c = ev.__bindgen_anon_1.connect;
                if connect_up(ev) {
                    dana_link_up(c.conn_handle);
                } else if DANA_CONN.load(Ordering::Relaxed) != c.conn_handle {
                    dana_advertise_now();
                }
            }
            sys::BLE_GAP_EVENT_DISCONNECT => {
                let d = ev.__bindgen_anon_1.disconnect;
                log::info!("ble: Dana-i disconnected (reason 0x{:x})", d.reason);
                let _ = repair_end(
                    &mut *std::ptr::addr_of_mut!(PUMP_REPAIR),
                    d.conn.conn_handle,
                    false,
                );
                DANA_CONN.store(CONN_NONE, Ordering::Relaxed);
                DANA_EVENTS.push(DanaEv::Disconnected, "Dana-i");
                dana_advertise_now();
            }
            sys::BLE_GAP_EVENT_ADV_COMPLETE => {
                let h = adv_link(ev);
                if h != CONN_NONE {
                    dana_link_up(h);
                }
                let reason = ev.__bindgen_anon_1.adv_complete.reason;
                let restart = ADV.lock().unwrap().pump_watch.ended(reason);
                if restart && DANA_CONN.load(Ordering::Relaxed) == CONN_NONE {
                    dana_advertise_now();
                }
            }
            sys::BLE_GAP_EVENT_ENC_CHANGE => {
                let ec = ev.__bindgen_anon_1.enc_change;
                let _ = repair_end(
                    &mut *std::ptr::addr_of_mut!(PUMP_REPAIR),
                    ec.conn_handle,
                    ec.status == 0,
                );
            }
            sys::BLE_GAP_EVENT_MTU => {
                log::info!("ble: Dana-i MTU {}", ev.__bindgen_anon_1.mtu.value);
            }
            sys::BLE_GAP_EVENT_PASSKEY_ACTION => {
                let pk = ev.__bindgen_anon_1.passkey;
                if pk.params.action as u32 == sys::BLE_SM_IOACT_DISP {
                    let pin = DANA_PASSKEY.load(Ordering::Relaxed);
                    log::warn!("ble: Dana-i pairing passkey {pin:06}: enter on phone");
                    let mut io = sys::ble_sm_io {
                        action: sys::BLE_SM_IOACT_DISP as u8,
                        __bindgen_anon_1: sys::ble_sm_io__bindgen_ty_1 { passkey: pin },
                    };
                    let _ = sys::ble_sm_inject_io(pk.conn_handle, &mut io);
                }
            }
            sys::BLE_GAP_EVENT_REPEAT_PAIRING => {
                let rp = ev.__bindgen_anon_1.repeat_pairing;
                let mut desc = sys::ble_gap_conn_desc::default();
                if sys::ble_gap_conn_find(rp.conn_handle, &mut desc) == 0 {
                    repair_begin(
                        &mut *std::ptr::addr_of_mut!(PUMP_REPAIR),
                        0,
                        rp.conn_handle,
                        &desc.peer_id_addr,
                    );
                }
                return sys::BLE_GAP_REPEAT_PAIRING_RETRY as c_int;
            }
            _ => {}
        }
        0
    }
}

extern "C" fn gap_listen(event: *mut sys::ble_gap_event, _arg: *mut c_void) -> c_int {
    unsafe {
        let ev = &*event;
        match ev.type_ as u32 {
            sys::BLE_GAP_EVENT_CONNECT => {
                let c = ev.__bindgen_anon_1.connect;
                log::info!(
                    "ble: gap connect link {} status {}",
                    c.conn_handle,
                    c.status
                );
            }
            sys::BLE_GAP_EVENT_DISCONNECT => {
                let d = ev.__bindgen_anon_1.disconnect;
                log::info!(
                    "ble: gap disconnect link {} reason 0x{:x}",
                    d.conn.conn_handle,
                    d.reason
                );
            }
            sys::BLE_GAP_EVENT_ADV_COMPLETE => {
                let ac = ev.__bindgen_anon_1.adv_complete;
                log::info!(
                    "ble: gap adv set {} ended reason {} link {}",
                    ac.instance,
                    ac.reason,
                    ac.conn_handle
                );
            }
            sys::BLE_GAP_EVENT_ENC_CHANGE => {
                let ec = ev.__bindgen_anon_1.enc_change;
                log::info!("ble: gap enc link {} status {}", ec.conn_handle, ec.status);
            }
            _ => {}
        }
        0
    }
}

extern "C" fn on_sync() {
    unsafe {
        if !LISTENING.swap(true, Ordering::SeqCst) {
            let _ = sys::ble_gap_event_listener_register(
                std::ptr::addr_of_mut!(GAP_LISTENER),
                Some(gap_listen),
                std::ptr::null_mut(),
            );
        }
        // Install split bond store AFTER ble_store_config_init() runs during host startup.
        sys::ble_hs_cfg.store_read_cb = Some(split_read);
        sys::ble_hs_cfg.store_write_cb = Some(split_write);
        sys::ble_hs_cfg.store_delete_cb = Some(split_delete);
        restore_cgm_irks();
        let _ = sys::ble_hs_util_ensure_addr(0);
        let mut own = 0u8;
        let _ = sys::ble_hs_id_infer_auto(0, &mut own);
        OWN_ADDR_TYPE.store(own, Ordering::Relaxed);
        let mut addr = [0u8; 6];
        let _ = sys::ble_hs_id_copy_addr(own, addr.as_mut_ptr(), std::ptr::null_mut());
        log::info!(
            "ble: Bluetooth address {:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
            addr[5],
            addr[4],
            addr[3],
            addr[2],
            addr[1],
            addr[0]
        );
        SYNCED.store(true, Ordering::SeqCst);
        if !PUMP_NONE_MODE.load(Ordering::Relaxed) {
            if MEDTRUM_MODE.load(Ordering::Relaxed) {
                medtrum_advertise_now();
            } else if TANDEM_MODE.load(Ordering::Relaxed) {
                tandem_advertise_now();
            } else if DANA_MODE.load(Ordering::Relaxed) {
                dana_advertise_now();
            } else {
                pod_advertise_now();
            }
        }
        cgm_advertise_now();
    }
}

extern "C" fn on_reset(reason: c_int) {
    log::warn!("ble: Bluetooth host reset: {reason}");
    SYNCED.store(false, Ordering::SeqCst);
    for slot in CGM_CONNS.iter() {
        slot.store(CONN_NONE, Ordering::Relaxed);
    }
    #[cfg(feature = "cgm-eversense")]
    crate::eversense_app::reset_link();
}

extern "C" fn host_task(_arg: *mut c_void) {
    unsafe {
        sys::nimble_port_run();
        sys::nimble_port_freertos_deinit();
    }
}

// ---- public API --------------------------------------------------------------

pub fn start(pump_mode: u8, fw: u8, adv_name: Option<&str>) {
    #[cfg(feature = "cgm-eversense")]
    crate::eversense_app::set_radio(crate::eversense_app::RadioHooks {
        send: e3_send,
        advertise: e3_advertise,
        disconnect: e3_disconnect,
    });
    unsafe {
        drop_stale_local_irk();
        YPSO_MODE.store(pump_mode == PUMP_YPSO, Ordering::Relaxed);
        MEDTRUM_MODE.store(pump_mode == PUMP_MEDTRUM, Ordering::Relaxed);
        TANDEM_MODE.store(pump_mode == PUMP_TANDEM, Ordering::Relaxed);
        DANA_MODE.store(pump_mode == PUMP_DANA, Ordering::Relaxed);
        PUMP_NONE_MODE.store(pump_mode == PUMP_NONE, Ordering::Relaxed);
        if let Some(name) = adv_name {
            let mut st = ADV.lock().unwrap();
            if pump_mode == PUMP_TANDEM {
                st.tandem_name = name.to_string();
            } else if pump_mode == PUMP_DANA {
                st.dana_name = name.to_string();
            } else {
                st.ypso_name = name.to_string();
            }
        }
        assert_eq!(
            sys::nimble_port_init(),
            sys::ESP_OK,
            "nimble_port_init failed"
        );
        sys::ble_hs_cfg.sync_cb = Some(on_sync);
        sys::ble_hs_cfg.reset_cb = Some(on_reset);
        sys::ble_hs_cfg.store_status_cb = Some(sys::ble_store_util_status_rr);
        sys::ble_hs_cfg.set_sm_bonding(1);
        security_for(true);
        sys::ble_hs_cfg.set_sm_sc(0);
        sys::ble_svc_gatt_init();

        let mut tables = vec![build_gap_services()];
        match pump_mode {
            PUMP_YPSO => {
                #[cfg(feature = "pump-ypso")]
                tables.push(build_ypso_services(fw));
            }
            PUMP_MEDTRUM => {
                #[cfg(feature = "pump-medtrum")]
                tables.push(build_medtrum_services());
            }
            PUMP_TANDEM => {
                #[cfg(feature = "pump-tandem")]
                tables.push(build_tandem_services());
            }
            PUMP_DANA => {
                #[cfg(feature = "pump-dana")]
                tables.push(build_dana_services());
            }
            PUMP_NONE => {}
            PUMP_POD => {
                #[cfg(feature = "pump-dash")]
                tables.push(build_pod_services());
            }
            _ => {}
        }
        #[cfg(any(feature = "cgm-dexcom", feature = "cgm-air"))]
        tables.push(build_cgm_services());
        #[cfg(feature = "cgm-air")]
        tables.push(build_air_services());
        #[cfg(feature = "cgm-eversense")]
        tables.push(build_e3_services());

        for tbl in tables {
            assert_eq!(
                sys::ble_gatts_count_cfg(tbl),
                0,
                "ble_gatts_count_cfg failed"
            );
            assert_eq!(sys::ble_gatts_add_svcs(tbl), 0, "ble_gatts_add_svcs failed");
        }
        ble_store_config_init();
        sys::nimble_port_freertos_init(Some(host_task));
    }
    spawn_house();
}

pub fn passkey() -> i32 {
    PASSKEY_SHOWN.load(Ordering::Relaxed)
}

pub fn pod_connected() -> bool {
    POD_CONN.load(Ordering::Relaxed) != CONN_NONE
}

pub fn medtrum_connected() -> bool {
    MEDTRUM_CONN.load(Ordering::Relaxed) != CONN_NONE
}

/// The single driver of `adv_watch()` and `diag_line()`.
///
/// It lives here rather than in `cgm_app`'s tick because that tick is only
/// compiled for Dexcom/Air: an E3-only image would lose the watchdog's grace
/// path and stop advertising after a connect that never lands. Two drivers
/// would double-advance `AdvWatch` and break the grace timing.
fn spawn_house() {
    let _ = thread::Builder::new()
        .name("ble-house".into())
        .stack_size(4096)
        .spawn(|| {
            let mut i = 0u32;
            loop {
                // `adv_watch` itself no-ops until sync; skip the diag line too
                // so host startup does not log "radio not synced" every second.
                if SYNCED.load(Ordering::Relaxed) {
                    adv_watch(json_util::now_s());
                    if i.is_multiple_of(60) {
                        diag_line();
                    }
                }
                i = i.wrapping_add(1);
                thread::sleep(Duration::from_secs(1));
            }
        });
}

pub fn adv_watch(now: i64) {
    if !SYNCED.load(Ordering::Relaxed) {
        return;
    }
    let (pump_due, cgm_due) = {
        let mut st = ADV.lock().unwrap();
        let pump_wanted = if PUMP_NONE_MODE.load(Ordering::Relaxed) {
            false
        } else if MEDTRUM_MODE.load(Ordering::Relaxed) {
            st.medtrum_on && MEDTRUM_CONN.load(Ordering::Relaxed) == CONN_NONE
        } else if TANDEM_MODE.load(Ordering::Relaxed) {
            st.tandem_set && TANDEM_CONN.load(Ordering::Relaxed) == CONN_NONE
        } else if DANA_MODE.load(Ordering::Relaxed) {
            DANA_CONN.load(Ordering::Relaxed) == CONN_NONE
        } else {
            POD_CONN.load(Ordering::Relaxed) == CONN_NONE
        };
        let pump_active = unsafe { sys::ble_gap_ext_adv_active(POD_INSTANCE) != 0 };
        let pd = st.pump_watch.due(pump_wanted, pump_active, now);

        let cgm_wanted = st.cgm_on
            && (st.cgm_kind == CgmAdvKind::Air
                || CGM_CONNS[0].load(Ordering::Relaxed) == CONN_NONE);
        let cgm_active = unsafe { sys::ble_gap_ext_adv_active(CGM_INSTANCE) != 0 };
        let cd = st.cgm_watch.due(cgm_wanted, cgm_active, now);
        (pd, cd)
    };
    if pump_due && !PUMP_NONE_MODE.load(Ordering::Relaxed) {
        log::warn!(
            "ble: restarting idle advertising set 0 ({})",
            set_name(POD_INSTANCE)
        );
        if MEDTRUM_MODE.load(Ordering::Relaxed) {
            medtrum_advertise_now();
        } else if TANDEM_MODE.load(Ordering::Relaxed) {
            tandem_advertise_now();
        } else if DANA_MODE.load(Ordering::Relaxed) {
            dana_advertise_now();
        } else {
            pod_advertise_now();
        }
    }
    if cgm_due {
        log::warn!(
            "ble: restarting idle advertising set 1 ({})",
            set_name(CGM_INSTANCE)
        );
        cgm_advertise_now();
    }
}

pub fn diag_line() {
    if !SYNCED.load(Ordering::Relaxed) {
        log::info!("ble: radio not synced");
        return;
    }
    let mut host_links = 0usize;
    unsafe {
        for h in 0..32u16 {
            let mut d = sys::ble_gap_conn_desc::default();
            if sys::ble_gap_conn_find(h, &mut d) == 0 {
                host_links += 1;
            }
        }
        let pump_up = POD_CONN.load(Ordering::Relaxed) != CONN_NONE
            || MEDTRUM_CONN.load(Ordering::Relaxed) != CONN_NONE
            || TANDEM_CONN.load(Ordering::Relaxed) != CONN_NONE
            || DANA_CONN.load(Ordering::Relaxed) != CONN_NONE;
        log::info!(
            "ble: radio pump {}, CGM {}/{}, host links {host_links}, set0 {}, set1 {}",
            if pump_up { "up" } else { "none" },
            if CGM_CONNS[0].load(Ordering::Relaxed) != CONN_NONE {
                "up"
            } else {
                "-"
            },
            if CGM_CONNS[1].load(Ordering::Relaxed) != CONN_NONE {
                "up"
            } else {
                "-"
            },
            if sys::ble_gap_ext_adv_active(POD_INSTANCE) != 0 {
                "on"
            } else {
                "off"
            },
            if sys::ble_gap_ext_adv_active(CGM_INSTANCE) != 0 {
                "on"
            } else {
                "off"
            },
        );
    }
}

pub fn forget_bonds() {
    let raw = store::load_ypso_peers();
    STORE_NS_FORCE.store(0, Ordering::Relaxed);
    unsafe {
        for chunk in raw.chunks_exact(7) {
            let a = sys::ble_addr_t {
                type_: chunk[0],
                val: chunk[1..].try_into().unwrap(),
            };
            let _ = sys::ble_store_util_delete_peer(&a);
        }
    }
    STORE_NS_FORCE.store(-1, Ordering::Relaxed);
    store::save_ypso_peers(&[]);
}

pub fn forget_half(cgm: bool, old_device: &str) -> usize {
    let cap = 2 * MAX_BONDS;
    let mut all = vec![BondAddr::default(); cap];
    let mut pick = vec![BondAddr::default(); cap];
    let mut n = 0usize;
    unsafe {
        for t in [
            sys::BLE_STORE_OBJ_TYPE_OUR_SEC,
            sys::BLE_STORE_OBJ_TYPE_PEER_SEC,
        ] {
            let mut idx = 0u32;
            while n < cap {
                let mut k: sys::ble_store_key = std::mem::zeroed();
                k.sec.peer_addr = BLE_ADDR_ANY;
                k.sec.idx = idx as u8;
                let mut v: sys::ble_store_value = std::mem::zeroed();
                if ble_store_config_read(t as c_int, &k, &mut v) != 0 {
                    break;
                }
                all[n] = BondAddr {
                    addr_type: v.sec.peer_addr.type_,
                    val: v.sec.peer_addr.val,
                };
                n += 1;
                idx += 1;
            }
        }
        let m = bond_half_pick(&all[..n], cgm, &mut pick);
        STORE_NS_FORCE.store(i32::from(cgm), Ordering::Relaxed);
        for item in &pick[..m] {
            let a = sys::ble_addr_t {
                type_: item.addr_type,
                val: item.val,
            };
            let _ = sys::ble_store_util_delete_peer(&a);
        }
        STORE_NS_FORCE.store(-1, Ordering::Relaxed);
        if !cgm {
            store::save_ypso_peers(&[]);
        }
        log::warn!("ble: bonds forgotten for old {old_device}: {m}");
        m
    }
}

fn notify(conn: u16, handle: u16, data: &[u8]) {
    if conn == CONN_NONE {
        return;
    }
    for _ in 0..100 {
        unsafe {
            let om = sys::ble_hs_mbuf_from_flat(data.as_ptr() as *const c_void, data.len() as u16);
            if !om.is_null() {
                let rc = sys::ble_gatts_notify_custom(conn, handle, om);
                if rc == 0 {
                    return;
                }
                if rc != sys::BLE_HS_ENOMEM as c_int {
                    log::warn!("ble: notification failed: {rc}");
                    return;
                }
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
    log::warn!("ble: notification dropped: no buffers");
}

// ---- pod adapter hooks -------------------------------------------------------

#[cfg(feature = "pump-dash")]
pub fn pod_next_event(timeout_ms: u32) -> Option<DashEv> {
    let dur = if timeout_ms == DASH_WAIT_FOREVER {
        None
    } else {
        Some(Duration::from_millis(u64::from(timeout_ms)))
    };
    POD_EVENTS.pop_timeout(dur)
}

#[cfg(feature = "pump-dash")]
pub fn pod_notify_cmd(data: &[u8]) {
    unsafe { notify(POD_CONN.load(Ordering::Relaxed), CMD_HANDLE, data) };
}

#[cfg(feature = "pump-dash")]
pub fn pod_notify_data(data: &[u8]) {
    let is_o5 = ADV.lock().unwrap().pod_type == DashPodType::O5 as u8;
    let h = unsafe {
        if is_o5 {
            O5_DATA_HANDLE
        } else {
            DATA_HANDLE
        }
    };
    notify(POD_CONN.load(Ordering::Relaxed), h, data);
}

#[cfg(feature = "pump-dash")]
pub fn pod_disconnect() {
    let c = POD_CONN.load(Ordering::Relaxed);
    if c != CONN_NONE {
        unsafe {
            let _ =
                sys::ble_gap_terminate(c, sys::ble_error_codes_BLE_ERR_REM_USER_CONN_TERM as u8);
        }
    }
}

#[cfg(feature = "pump-dash")]
pub fn pod_advertise(adv: &DashAdv) {
    {
        let mut st = ADV.lock().unwrap();
        st.pod_type = adv.pod_type;
        st.adv_id = adv.id;
        st.adv_pdm_id = adv.pdm_id;
        st.adv_fault = adv.fault;
        st.adv_alerts = adv.alerts;
    }
    pod_advertise_now();
}

// ---- CGM / Air adapter hooks -------------------------------------------------

#[cfg(any(feature = "cgm-dexcom", feature = "cgm-air"))]
pub fn cgm_send(chr: CgmChr, data: &[u8]) {
    let h = unsafe { DEX_HANDLE[chr as usize] };
    notify(CGM_CONNS[0].load(Ordering::Relaxed), h, data);
}

#[cfg(any(feature = "cgm-dexcom", feature = "cgm-air"))]
pub fn cgm_disconnect() {
    let c = CGM_CONNS[0].load(Ordering::Relaxed);
    if c != CONN_NONE {
        unsafe {
            let _ =
                sys::ble_gap_terminate(c, sys::ble_error_codes_BLE_ERR_REM_USER_CONN_TERM as u8);
        }
    }
}

#[cfg(any(feature = "cgm-dexcom", feature = "cgm-air"))]
pub fn cgm_advertise(on: bool, name: &str, addr: &[u8; 6]) {
    {
        let mut st = ADV.lock().unwrap();
        st.cgm_on = on;
        if on {
            st.cgm_kind = CgmAdvKind::Dexcom;
        }
        st.cgm_name = name.to_string();
        st.cgm_addr = *addr;
    }
    cgm_advertise_now();
}

#[cfg(feature = "cgm-air")]
pub fn air_send(slot: usize, chr: AirChr, data: &[u8]) {
    if slot < AIR_CONNS {
        let h = unsafe { AIR_HANDLE[chr as usize] };
        notify(CGM_CONNS[slot].load(Ordering::Relaxed), h, data);
    }
}

#[cfg(feature = "cgm-air")]
pub fn air_disconnect(slot: usize) {
    if slot < AIR_CONNS {
        let c = CGM_CONNS[slot].load(Ordering::Relaxed);
        if c != CONN_NONE {
            unsafe {
                let _ = sys::ble_gap_terminate(
                    c,
                    sys::ble_error_codes_BLE_ERR_REM_USER_CONN_TERM as u8,
                );
            }
        }
    }
}

#[cfg(feature = "cgm-air")]
pub fn air_advertise(on: bool, name: &str, addr: &[u8; 6]) {
    {
        let mut st = ADV.lock().unwrap();
        st.cgm_on = on;
        if on {
            st.cgm_kind = CgmAdvKind::Air;
        }
        st.cgm_name = name.to_string();
        st.cgm_addr = *addr;
    }
    cgm_advertise_now();
}

#[cfg(feature = "cgm-air")]
pub fn air_adv_active() -> bool {
    SYNCED.load(Ordering::Relaxed) && unsafe { sys::ble_gap_ext_adv_active(CGM_INSTANCE) != 0 }
}

#[cfg(feature = "cgm-air")]
pub fn air_forget(peer: &AirPeer) {
    let a = sys::ble_addr_t {
        type_: peer.kind,
        val: peer.val,
    };
    STORE_NS_FORCE.store(1, Ordering::Relaxed);
    let rc = unsafe { sys::ble_store_util_delete_peer(&a) };
    STORE_NS_FORCE.store(-1, Ordering::Relaxed);
    log::info!(
        "ble: CareSens Air keys for ..{:02X} forgotten ({rc})",
        peer.val[0]
    );
}

// ---- Eversense E3 adapter hooks ----------------------------------------------

#[cfg(feature = "cgm-eversense")]
pub fn e3_send(data: &[u8]) {
    let h = unsafe { E3_RSP_HANDLE };
    notify(CGM_CONNS[0].load(Ordering::Relaxed), h, data);
}

#[cfg(feature = "cgm-eversense")]
pub fn e3_disconnect() {
    let c = CGM_CONNS[0].load(Ordering::Relaxed);
    if c != CONN_NONE {
        unsafe {
            let _ =
                sys::ble_gap_terminate(c, sys::ble_error_codes_BLE_ERR_REM_USER_CONN_TERM as u8);
        }
    }
}

#[cfg(feature = "cgm-eversense")]
pub fn e3_advertise(on: bool, name: &str, addr: &[u8; 6]) {
    {
        let mut st = ADV.lock().unwrap();
        st.cgm_on = on;
        // A teardown says the set is off, not that the E3 owns it.
        if on {
            st.cgm_kind = CgmAdvKind::E3;
        }
        st.cgm_name = name.to_string();
        st.cgm_addr = *addr;
    }
    cgm_advertise_now();
}

// ---- Medtrum adapter hooks ---------------------------------------------------

#[cfg(feature = "pump-medtrum")]
pub fn medtrum_next_event(timeout: Duration) -> Option<MedtrumEv> {
    MEDTRUM_EVENTS.pop_timeout(Some(timeout))
}

#[cfg(feature = "pump-medtrum")]
pub fn medtrum_notify(data: &[u8]) {
    unsafe {
        notify(
            MEDTRUM_CONN.load(Ordering::Relaxed),
            MEDTRUM_WRITE_HANDLE,
            data,
        )
    };
}

#[cfg(feature = "pump-medtrum")]
pub fn medtrum_notify_status(data: &[u8]) {
    if MEDTRUM_STATUS_NOTIFY.load(Ordering::Relaxed) {
        unsafe {
            notify(
                MEDTRUM_CONN.load(Ordering::Relaxed),
                MEDTRUM_READ_HANDLE,
                data,
            )
        };
    }
}

#[cfg(feature = "pump-medtrum")]
pub fn medtrum_advertise(on: bool, sn: [u8; 4]) {
    {
        let mut st = ADV.lock().unwrap();
        st.medtrum_on = on;
        st.medtrum_sn = sn;
    }
    medtrum_advertise_now();
}

// ---- Tandem adapter hooks ----------------------------------------------------

#[cfg(feature = "pump-tandem")]
pub fn tandem_next_event(timeout: Duration) -> Option<TandemEv> {
    TANDEM_EVENTS.pop_timeout(Some(timeout))
}

#[cfg(feature = "pump-tandem")]
pub fn tandem_notify(chr: TdChr, data: &[u8]) {
    unsafe {
        notify(
            TANDEM_CONN.load(Ordering::Relaxed),
            TANDEM_HANDLE[chr as usize],
            data,
        )
    };
}

#[cfg(feature = "pump-tandem")]
pub fn tandem_disconnect() {
    let c = TANDEM_CONN.load(Ordering::Relaxed);
    if c != CONN_NONE {
        unsafe {
            let _ =
                sys::ble_gap_terminate(c, sys::ble_error_codes_BLE_ERR_REM_USER_CONN_TERM as u8);
        }
    }
}

#[cfg(feature = "pump-tandem")]
pub fn tandem_advertise(state: TdPairingState, name: &str) {
    {
        let mut st = ADV.lock().unwrap();
        st.tandem_set = true;
        st.tandem_state = state as u8;
        st.tandem_name = name.to_string();
    }
    tandem_advertise_now();
}

// ---- Dana-i adapter hooks ----------------------------------------------------

#[cfg(feature = "pump-dana")]
pub fn dana_set_passkey(passkey: u32) {
    DANA_PASSKEY.store(passkey, Ordering::Relaxed);
}

#[cfg(feature = "pump-dana")]
pub fn dana_next_event(timeout: Duration) -> Option<DanaEv> {
    DANA_EVENTS.pop_timeout(Some(timeout))
}

#[cfg(feature = "pump-dana")]
pub fn dana_notify(data: &[u8]) {
    unsafe { notify(DANA_CONN.load(Ordering::Relaxed), DANA_NOTIFY_HANDLE, data) };
}

#[cfg(feature = "pump-dana")]
pub fn dana_connected() -> bool {
    DANA_CONN.load(Ordering::Relaxed) != CONN_NONE
}

#[cfg(feature = "pump-dana")]
pub fn dana_disconnect() {
    let c = DANA_CONN.load(Ordering::Relaxed);
    if c != CONN_NONE {
        unsafe {
            let _ =
                sys::ble_gap_terminate(c, sys::ble_error_codes_BLE_ERR_REM_USER_CONN_TERM as u8);
        }
    }
}
