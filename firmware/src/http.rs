//! ESP-IDF HTTP server preserving all existing web UI & JSON API routes,
//! adding `GET /capabilities`, ETag/304 gzipped HTML, `POST /ota`, and
//! captive-portal wildcard `/*` registered last.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::Mutex;

use esp_idf_sys as sys;
use espsim_core::portal::{portal_decide, PortalAction};
use espsim_protocol::CommandRoute;

use crate::config::PUMP_YPSO;
use crate::remote;
use crate::router::{self, RouteQuery, RouteResponse};

static PANEL_HTML_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/panel.html.gz"));
static PUMP_HTML_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pump.html.gz"));
static SETTINGS_HTML_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/settings.html.gz"));
static SETUP_HTML_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/setup.html.gz"));
static FAVICON_SVG: &[u8] = include_bytes!("../web/favicon.svg");

const SETUP_COOKIE: &CStr = c"setup=done; Path=/; Max-Age=604800";

static RESTART_TIMER: Mutex<usize> = Mutex::new(0);

extern "C" fn do_restart(_arg: *mut c_void) {
    unsafe {
        sys::esp_restart();
    }
}

pub fn restart_soon() {
    crate::medtrum_app::flush();
    crate::dana_app::flush();
    let mut slot = RESTART_TIMER.lock().unwrap();
    if *slot == 0 {
        let args = sys::esp_timer_create_args_t {
            callback: Some(do_restart),
            arg: std::ptr::null_mut(),
            dispatch_method: sys::esp_timer_dispatch_t_ESP_TIMER_TASK,
            name: c"restart".as_ptr(),
            skip_unhandled_events: false,
        };
        let mut handle: sys::esp_timer_handle_t = std::ptr::null_mut();
        if unsafe { sys::esp_timer_create(&args, &mut handle) } == sys::ESP_OK {
            *slot = handle as usize;
        }
    }
    if *slot != 0 {
        unsafe {
            let _ = sys::esp_timer_start_once(*slot as sys::esp_timer_handle_t, 1_000_000);
        }
    }
}

fn req_uri(req: *mut sys::httpd_req_t) -> String {
    unsafe {
        CStr::from_ptr((*req).uri.as_ptr() as *const c_char)
            .to_string_lossy()
            .into_owned()
    }
}

fn req_method_str(req: *mut sys::httpd_req_t) -> &'static str {
    let m = unsafe { (*req).method };
    if m == sys::http_method_HTTP_GET as i32 {
        "GET"
    } else if m == sys::http_method_HTTP_POST as i32 {
        "POST"
    } else {
        "OTHER"
    }
}

fn get_hdr(req: *mut sys::httpd_req_t, name: &str) -> Option<String> {
    let cname = CString::new(name).ok()?;
    let mut buf = [0u8; 64];
    let err = unsafe {
        sys::httpd_req_get_hdr_value_str(
            req,
            cname.as_ptr(),
            buf.as_mut_ptr() as *mut c_char,
            buf.len(),
        )
    };
    if err != sys::ESP_OK {
        return None;
    }
    let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8(buf[..nul].to_vec()).ok()
}

fn set_hdr(req: *mut sys::httpd_req_t, name: &'static CStr, value: &'static CStr) {
    unsafe {
        let _ = sys::httpd_resp_set_hdr(req, name.as_ptr(), value.as_ptr());
    }
}

fn set_hdr_cstr(req: *mut sys::httpd_req_t, name: &'static CStr, value: &CStr) {
    unsafe {
        let _ = sys::httpd_resp_set_hdr(req, name.as_ptr(), value.as_ptr());
    }
}

fn set_type(req: *mut sys::httpd_req_t, ctype: &'static CStr) {
    unsafe {
        let _ = sys::httpd_resp_set_type(req, ctype.as_ptr());
    }
}

fn set_status(req: *mut sys::httpd_req_t, status: &'static CStr) {
    unsafe {
        let _ = sys::httpd_resp_set_status(req, status.as_ptr());
    }
}

fn send_bytes(req: *mut sys::httpd_req_t, data: &[u8]) -> sys::esp_err_t {
    unsafe {
        sys::httpd_resp_send(
            req,
            if data.is_empty() {
                std::ptr::null()
            } else {
                data.as_ptr() as *const c_char
            },
            data.len() as isize,
        )
    }
}

fn send_err(req: *mut sys::httpd_req_t, status: u16, msg: &str) -> sys::esp_err_t {
    let code = match status {
        404 => sys::httpd_err_code_t_HTTPD_404_NOT_FOUND,
        500 => sys::httpd_err_code_t_HTTPD_500_INTERNAL_SERVER_ERROR,
        _ => sys::httpd_err_code_t_HTTPD_400_BAD_REQUEST,
    };
    let cmsg = CString::new(msg).unwrap_or_else(|_| CString::new("error").unwrap());
    unsafe {
        let _ = sys::httpd_resp_send_err(req, code, cmsg.as_ptr());
    }
    sys::ESP_OK
}

fn send_gz_page(req: *mut sys::httpd_req_t, gz: &[u8]) -> sys::esp_err_t {
    let tag = remote::app_elf_etag();
    let tag_c = CString::new(tag.as_str()).unwrap_or_else(|_| CString::new("\"\"").unwrap());
    set_hdr_cstr(req, c"ETag", &tag_c);
    set_hdr(req, c"Cache-Control", c"no-cache");
    let rc = if get_hdr(req, "If-None-Match").as_deref() == Some(tag.as_str()) {
        set_status(req, c"304 Not Modified");
        send_bytes(req, &[])
    } else {
        set_type(req, c"text/html; charset=utf-8");
        set_hdr(req, c"Content-Encoding", c"gzip");
        send_bytes(req, gz)
    };
    drop(tag_c);
    rc
}

fn redirect(req: *mut sys::httpd_req_t, loc: &'static CStr, body: &[u8]) -> sys::esp_err_t {
    set_status(req, c"302 Found");
    set_hdr(req, c"Location", loc);
    set_type(req, c"text/plain");
    send_bytes(req, body)
}

fn setup_cookie_done(req: *mut sys::httpd_req_t) -> bool {
    let mut val = [0u8; 8];
    let mut len = val.len();
    let err = unsafe {
        sys::httpd_req_get_cookie_val(
            req,
            c"setup".as_ptr(),
            val.as_mut_ptr() as *mut c_char,
            &mut len,
        )
    };
    err == sys::ESP_OK && val.starts_with(b"done")
}

fn read_body(req: *mut sys::httpd_req_t, max: usize) -> Option<String> {
    let clen = unsafe { (*req).content_len };
    if clen > max {
        return None;
    }
    let mut buf = vec![0u8; clen];
    let mut got = 0usize;
    while got < clen {
        let r =
            unsafe { sys::httpd_req_recv(req, buf[got..].as_mut_ptr() as *mut c_char, clen - got) };
        if r <= 0 {
            return None;
        }
        got += r as usize;
    }
    String::from_utf8(buf).ok()
}

fn parse_query(req: *mut sys::httpd_req_t) -> RouteQuery {
    let mut out = RouteQuery::default();
    let mut q = [0u8; 64];
    let err =
        unsafe { sys::httpd_req_get_url_query_str(req, q.as_mut_ptr() as *mut c_char, q.len()) };
    if err != sys::ESP_OK {
        return out;
    }
    let mut val = [0u8; 16];
    for key in ["since", "before", "max"] {
        let ck = CString::new(key).unwrap();
        if unsafe {
            sys::httpd_query_key_value(
                q.as_ptr() as *const c_char,
                ck.as_ptr(),
                val.as_mut_ptr() as *mut c_char,
                val.len(),
            )
        } == sys::ESP_OK
        {
            let nul = val.iter().position(|&b| b == 0).unwrap_or(val.len());
            if let Ok(s) = core::str::from_utf8(&val[..nul]) {
                match key {
                    "since" => out.since = s.parse().unwrap_or(0),
                    "before" => out.before = s.parse().unwrap_or(0),
                    "max" => out.max = s.parse().unwrap_or(0),
                    _ => {}
                }
            }
        }
    }
    out
}

fn send_route_response(req: *mut sys::httpd_req_t, resp: RouteResponse) -> sys::esp_err_t {
    match resp {
        RouteResponse::Json(s) => {
            set_type(req, c"application/json");
            set_hdr(req, c"Cache-Control", c"no-store");
            send_bytes(req, s.as_bytes())
        }
        RouteResponse::Text { body, next_log } => {
            set_type(req, c"text/plain; charset=utf-8");
            set_hdr(req, c"Cache-Control", c"no-store");
            let next_c = next_log.map(|n| CString::new(n.to_string()).unwrap());
            if let Some(ref nc) = next_c {
                set_hdr_cstr(req, c"X-Log-Next", nc);
            }
            let rc = send_bytes(req, body.as_bytes());
            drop(next_c);
            rc
        }
        RouteResponse::Error { status, message } => send_err(req, status, &message),
    }
}

extern "C" fn route_dispatch_handler(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    let uri = req_uri(req);
    let method = req_method_str(req);
    let route = CommandRoute::from_http(method, &uri);
    let body = if method == "POST" {
        let max_body = if route == CommandRoute::DeviceSettingsSet {
            2048
        } else {
            512
        };
        match read_body(req, max_body) {
            Some(b) => b,
            None => return send_err(req, 400, "bad request body"),
        }
    } else {
        String::new()
    };
    let query = parse_query(req);
    let resp = router::handle_route(route, &body, Some(query));
    send_route_response(req, resp)
}

extern "C" fn get_index_handler(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    let uri = req_uri(req);
    if portal_decide(
        Some(&uri),
        Some("GET"),
        crate::wifi::sta_joined(),
        setup_cookie_done(req),
    ) == PortalAction::RedirectSetup
    {
        return redirect(req, c"/setup", b"moved to /setup\n");
    }
    send_gz_page(req, PANEL_HTML_GZ)
}

extern "C" fn get_panel_handler(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    send_gz_page(req, PANEL_HTML_GZ)
}

extern "C" fn get_pump_handler(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    send_gz_page(req, PUMP_HTML_GZ)
}

extern "C" fn get_settings_handler(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    send_gz_page(req, SETTINGS_HTML_GZ)
}

extern "C" fn get_setup_handler(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    send_gz_page(req, SETUP_HTML_GZ)
}

extern "C" fn redirect_g7_handler(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    redirect(req, c"/cgm", b"moved to /cgm\n")
}

extern "C" fn redirect_pump_handler(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    redirect(req, c"/pump", b"moved to /pump\n")
}

extern "C" fn get_favicon_handler(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    set_type(req, c"image/svg+xml");
    set_hdr(req, c"Cache-Control", c"max-age=86400");
    send_bytes(req, FAVICON_SVG)
}

extern "C" fn get_ypso_history_handler(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    let text = if router::boot_pump() == PUMP_YPSO {
        crate::ypso_app::history_text(45)
    } else {
        "no YpsoPump\n".to_string()
    };
    set_type(req, c"text/plain; charset=utf-8");
    set_hdr(req, c"Cache-Control", c"no-store");
    send_bytes(req, text.as_bytes())
}

extern "C" fn post_setup_wifi_handler(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    let Some(body) = read_body(req, 256) else {
        return send_err(req, 400, "bad request body");
    };
    if let Err(e) = router::save_wifi_from_body(&body) {
        return send_err(req, 400, &e);
    }
    set_hdr(req, c"Set-Cookie", SETUP_COOKIE);
    restart_soon();
    send_bytes(req, b"saved; restarting\n")
}

extern "C" fn post_setup_dismiss_handler(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    set_hdr(req, c"Set-Cookie", SETUP_COOKIE);
    set_type(req, c"text/plain");
    send_bytes(req, b"dismissed\n")
}

extern "C" fn post_ota_handler(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    let clen = unsafe { (*req).content_len };
    let (handle, part) = match remote::ota_begin() {
        Ok(x) => x,
        Err(e) => return send_err(req, 500, &e),
    };
    let part_size = unsafe { (*part).size as usize };
    if clen < 1024 || clen > part_size {
        remote::ota_abort(handle);
        return send_err(req, 400, "send espsim-firmware.bin as the body\n");
    }
    log::warn!("http: new firmware over Wi-Fi: {clen} bytes");
    let mut buf = vec![0u8; 4096];
    let mut got = 0usize;
    let mut retries = 0u32;
    while got < clen {
        let want = (clen - got).min(buf.len());
        let r = unsafe { sys::httpd_req_recv(req, buf.as_mut_ptr() as *mut c_char, want) };
        if r == sys::HTTPD_SOCK_ERR_TIMEOUT && retries < 5 {
            retries += 1;
            continue;
        }
        if r <= 0 {
            remote::ota_abort(handle);
            return send_err(req, 500, "upload failed\n");
        }
        retries = 0;
        if let Err(e) = remote::ota_write(handle, &buf[..r as usize]) {
            remote::ota_abort(handle);
            log::error!("http: OTA write failed after {got} bytes: {e}");
            return send_err(req, 500, "upload failed\n");
        }
        got += r as usize;
    }
    if let Err(e) = remote::ota_finish(handle, part) {
        log::error!("http: OTA finish failed: {e}");
        return send_err(req, 400, &e);
    }
    log::warn!("http: firmware written ({got} bytes): restarting into it");
    restart_soon();
    send_bytes(
        req,
        b"ok: restarting into the new firmware (rolled back if it does not stay up a minute)\n",
    )
}

extern "C" fn portal_catch_all_handler(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    let uri = req_uri(req);
    let method = req_method_str(req);
    match portal_decide(
        Some(&uri),
        Some(method),
        crate::wifi::sta_joined(),
        setup_cookie_done(req),
    ) {
        PortalAction::ServeSetup | PortalAction::ProbeAppleHtml => send_gz_page(req, SETUP_HTML_GZ),
        PortalAction::RedirectSetup
        | PortalAction::ProbeAndroidRedirect
        | PortalAction::ProbeWindowsRedirect
        | PortalAction::ProbeFwlink => redirect(req, c"/setup", b"moved to /setup\n"),
        PortalAction::ProbeAppleSuccess => {
            set_type(req, c"text/html");
            send_bytes(
                req,
                b"<HTML><HEAD><TITLE>Success</TITLE></HEAD><BODY>Success</BODY></HTML>",
            )
        }
        PortalAction::ProbeAndroid204 => {
            set_status(req, c"204 No Content");
            set_type(req, c"text/plain");
            send_bytes(req, &[])
        }
        PortalAction::ProbeConnectTest => {
            set_type(req, c"text/plain");
            send_bytes(req, b"Microsoft Connect Test")
        }
        PortalAction::ProbeNcsi => {
            set_type(req, c"text/plain");
            send_bytes(req, b"Microsoft NCSI")
        }
        PortalAction::ServeApp => {
            set_status(req, c"404 Not Found");
            set_type(req, c"text/plain");
            send_bytes(req, b"not found\n")
        }
    }
}

fn reg(
    server: sys::httpd_handle_t,
    uri: &'static CStr,
    method: sys::httpd_method_t,
    handler: Option<unsafe extern "C" fn(r: *mut sys::httpd_req_t) -> sys::esp_err_t>,
) {
    let cfg = sys::httpd_uri_t {
        uri: uri.as_ptr(),
        method,
        handler,
        user_ctx: std::ptr::null_mut(),
    };
    let err = unsafe { sys::httpd_register_uri_handler(server, &cfg) };
    if err != sys::ESP_OK {
        log::error!("http: registering {} failed: {err}", uri.to_string_lossy());
    }
}

pub fn start() {
    let mut cfg = sys::httpd_config_t {
        task_priority: 5,
        stack_size: 12288,
        core_id: i32::MAX,
        task_caps: sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT,
        server_port: 80,
        ctrl_port: 32768,
        max_open_sockets: 7,
        max_uri_handlers: 64,
        max_resp_headers: 8,
        backlog_conn: 5,
        lru_purge_enable: true,
        recv_wait_timeout: 5,
        send_wait_timeout: 5,
        global_user_ctx: std::ptr::null_mut(),
        global_user_ctx_free_fn: None,
        global_transport_ctx: std::ptr::null_mut(),
        global_transport_ctx_free_fn: None,
        enable_so_linger: false,
        linger_timeout: 0,
        keep_alive_enable: false,
        keep_alive_idle: 0,
        keep_alive_interval: 0,
        keep_alive_count: 0,
        open_fn: None,
        close_fn: None,
        uri_match_fn: Some(sys::httpd_uri_match_wildcard),
        max_req_hdr_len: sys::CONFIG_HTTPD_MAX_REQ_HDR_LEN as usize,
        max_uri_len: sys::CONFIG_HTTPD_MAX_URI_LEN as usize,
    };

    let mut server: sys::httpd_handle_t = std::ptr::null_mut();
    let err = unsafe { sys::httpd_start(&mut server, &mut cfg) };
    assert_eq!(err, sys::ESP_OK, "httpd_start failed: {err}");

    let get = sys::http_method_HTTP_GET as sys::httpd_method_t;
    let post = sys::http_method_HTTP_POST as sys::httpd_method_t;
    let any = i32::MAX as sys::httpd_method_t;

    // Pages & icons
    reg(server, c"/", get, Some(get_index_handler));
    reg(server, c"/cgm", get, Some(get_panel_handler));
    reg(server, c"/g7", get, Some(redirect_g7_handler));
    reg(server, c"/pump", get, Some(get_pump_handler));
    reg(server, c"/pod", get, Some(redirect_pump_handler));
    reg(server, c"/medtrum", get, Some(redirect_pump_handler));
    reg(server, c"/settings", get, Some(get_settings_handler));
    reg(server, c"/favicon.svg", get, Some(get_favicon_handler));
    reg(server, c"/favicon.ico", get, Some(get_favicon_handler));

    // Unified JSON API routes
    reg(server, c"/capabilities", get, Some(route_dispatch_handler));
    reg(server, c"/status", get, Some(route_dispatch_handler));
    reg(server, c"/command", post, Some(route_dispatch_handler));
    reg(server, c"/cgm/status", get, Some(route_dispatch_handler));
    reg(server, c"/g7/status", get, Some(route_dispatch_handler));
    reg(server, c"/cgm/command", post, Some(route_dispatch_handler));
    reg(server, c"/g7/command", post, Some(route_dispatch_handler));
    reg(server, c"/ypso", get, Some(route_dispatch_handler));
    reg(server, c"/ypso", post, Some(route_dispatch_handler));
    reg(server, c"/patch", get, Some(route_dispatch_handler));
    reg(server, c"/patch", post, Some(route_dispatch_handler));
    reg(server, c"/patch/log", get, Some(route_dispatch_handler));
    reg(server, c"/tandem", get, Some(route_dispatch_handler));
    reg(server, c"/tandem", post, Some(route_dispatch_handler));
    reg(server, c"/dana", get, Some(route_dispatch_handler));
    reg(server, c"/dana", post, Some(route_dispatch_handler));
    reg(
        server,
        c"/settings/status",
        get,
        Some(route_dispatch_handler),
    );
    reg(
        server,
        c"/settings/wifi",
        post,
        Some(route_dispatch_handler),
    );
    reg(
        server,
        c"/settings/forget",
        post,
        Some(route_dispatch_handler),
    );
    reg(
        server,
        c"/settings/reboot",
        post,
        Some(route_dispatch_handler),
    );
    reg(
        server,
        c"/settings/pump",
        post,
        Some(route_dispatch_handler),
    );
    reg(
        server,
        c"/device/settings",
        get,
        Some(route_dispatch_handler),
    );
    reg(
        server,
        c"/device/settings",
        post,
        Some(route_dispatch_handler),
    );
    reg(server, c"/identify", post, Some(route_dispatch_handler));
    reg(server, c"/wifi", post, Some(route_dispatch_handler));
    reg(server, c"/tz", get, Some(route_dispatch_handler));
    reg(server, c"/tz", post, Some(route_dispatch_handler));
    reg(server, c"/log", get, Some(route_dispatch_handler));

    // Developer / remote routes
    reg(server, c"/ypsohistory", get, Some(get_ypso_history_handler));
    reg(server, c"/ota", post, Some(post_ota_handler));

    // Captive portal setup & catch-all (wildcard MUST be registered last!)
    reg(server, c"/setup", get, Some(get_setup_handler));
    reg(server, c"/setup/wifi", post, Some(post_setup_wifi_handler));
    reg(
        server,
        c"/setup/dismiss",
        post,
        Some(post_setup_dismiss_handler),
    );
    reg(server, c"/*", any, Some(portal_catch_all_handler));

    log::info!("http: server listening on port 80");
}
