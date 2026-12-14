//! Bluetooth and airplane mode through Windows.Devices.Radios / Devices.Enumeration (no admin, no Settings app): the radio switch,
//! paired devices with their connection state, pairing and connecting a nearby device, and removing a paired one. The WinRT calls
//! wait, so they run in a thread and leave their result in `STATE`, which the window reads on its next refresh.
use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use windows::{
    Devices::{
        Bluetooth::BluetoothDevice,
        Enumeration::{DeviceInformation, DeviceInformationUpdate, DevicePairingKinds, DevicePairingResultStatus, DeviceUnpairingResultStatus},
        Radios::{Radio, RadioKind, RadioState},
    },
    Foundation::TypedEventHandler,
    Win32::{
        Devices::Bluetooth::{
            BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindFirstRadio, BluetoothFindNextDevice, BluetoothFindRadioClose,
            BluetoothGetDeviceInfo, BluetoothSetServiceState, BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS,
            BLUETOOTH_FIND_RADIO_PARAMS, BLUETOOTH_SERVICE_DISABLE, BLUETOOTH_SERVICE_ENABLE,
        },
        Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, ERROR_NOT_FOUND, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SUCCESS, ERROR_TIMEOUT, HANDLE},
    },
    core::{HSTRING, Interface},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Dev {
    pub id: String,
    pub name: String,
    pub connected: bool,
}

#[derive(Default, Clone)]
pub struct State {
    pub bt: Option<bool>,        // a Bluetooth radio: on or off; None without one
    pub air: Option<bool>,       // every radio is off
    pub paired: Vec<Dev>,
    pub nearby: Vec<Dev>,
    pub scanning: bool,
    pub note: String,            // the outcome of the last pairing / removal
}

static STATE: Mutex<State> = Mutex::new(State { bt: None, air: None, paired: vec![], nearby: vec![], scanning: false, note: String::new() });
static BUSY: AtomicBool = AtomicBool::new(false);
const SCAN_TIME: Duration = Duration::from_secs(10);
const CONNECT_TIME: Duration = Duration::from_secs(8);
const DISCONNECT_TIME: Duration = Duration::from_secs(4);
const E_INVALIDARG: u32 = 0x8007_0057;

const AUDIO_SINK_SERVICE: windows::core::GUID = windows::core::GUID::from_u128(0x0000110b_0000_1000_8000_00805f9b34fb);
const HEADSET_SERVICE: windows::core::GUID = windows::core::GUID::from_u128(0x00001108_0000_1000_8000_00805f9b34fb);
const HANDS_FREE_SERVICE: windows::core::GUID = windows::core::GUID::from_u128(0x0000111e_0000_1000_8000_00805f9b34fb);
const AUDIO_SERVICES: &[windows::core::GUID] = &[AUDIO_SINK_SERVICE, HEADSET_SERVICE, HANDS_FREE_SERVICE];

pub fn state() -> State {
    STATE.lock().map(|s| s.clone()).unwrap_or_default()
}

fn with<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.lock().ok().map(|mut s| f(&mut s))
}

fn radios() -> Vec<Radio> {
    let _ = Radio::RequestAccessAsync().and_then(|a| a.join());
    Radio::GetRadiosAsync().and_then(|a| a.join()).map(|v| v.into_iter().collect()).unwrap_or_default()
}

/// Radio and device lists, read again in a thread (one at a time); `done` runs afterwards (to repaint).
pub fn refresh(done: impl FnOnce() + Send + 'static) {
    if BUSY.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        let rs = radios();
        let bt: Vec<_> = rs.iter().filter(|r| r.Kind().is_ok_and(|k| k == RadioKind::Bluetooth)).collect();
        let bt_on = (!bt.is_empty()).then(|| bt.iter().any(|r| r.State().is_ok_and(|s| s == RadioState::On)));
        let air = (!rs.is_empty()).then(|| rs.iter().all(|r| r.State().is_ok_and(|s| s != RadioState::On)));
        let paired = if bt_on == Some(true) { list(true) } else { vec![] };
        with(|s| (s.bt, s.air, s.paired) = (bt_on, air, paired));
        BUSY.store(false, Relaxed);
        done();
    });
}

fn list(paired: bool) -> Vec<Dev> {
    let Ok(sel) = BluetoothDevice::GetDeviceSelectorFromPairingState(paired) else { return vec![] };
    let Ok(all) = DeviceInformation::FindAllAsyncAqsFilter(&sel).and_then(|a| a.join()) else { return vec![] };
    let mut out: Vec<Dev> = all
        .into_iter()
        .filter_map(|d| {
            let (id, name) = (d.Id().ok()?.to_string(), d.Name().ok()?.to_string());
            let connected = paired && BluetoothDevice::FromIdAsync(&HSTRING::from(&id)).and_then(|a| a.join()).and_then(|b| b.ConnectionStatus()).is_ok_and(|c| c.0 == 1);
            (!name.trim().is_empty()).then_some(Dev { id, name, connected })
        })
        .collect();
    sort_devices(&mut out);
    out
}

fn winrt_code(error: windows::core::Error) -> u32 {
    error.code().0 as u32
}

fn radio() -> Result<HANDLE, u32> {
    let params = BLUETOOTH_FIND_RADIO_PARAMS { dwSize: std::mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32 };
    let mut handle = HANDLE::default();
    let found = unsafe { BluetoothFindFirstRadio(&params, &mut handle) }.map_err(winrt_code)?;
    let _ = unsafe { BluetoothFindRadioClose(found) };
    (!handle.is_invalid()).then_some(handle).ok_or(ERROR_NOT_FOUND.0)
}

fn device_address(info: &BLUETOOTH_DEVICE_INFO) -> u64 {
    unsafe { info.Address.Anonymous.ullLong }
}

fn search_device(handle: HANDLE, address: u64) -> Result<BLUETOOTH_DEVICE_INFO, u32> {
    let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
        fReturnAuthenticated: true.into(),
        fReturnRemembered: true.into(),
        fReturnConnected: true.into(),
        hRadio: handle,
        ..Default::default()
    };
    let mut info = BLUETOOTH_DEVICE_INFO { dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32, ..Default::default() };
    let found = unsafe { BluetoothFindFirstDevice(&params, &mut info) }.map_err(winrt_code)?;
    let mut result = None;
    loop {
        if device_address(&info) == address {
            result = Some(info);
            break;
        }
        if unsafe { BluetoothFindNextDevice(found, &mut info) }.is_err() {
            break;
        }
    }
    let _ = unsafe { BluetoothFindDeviceClose(found) };
    result.ok_or(ERROR_NOT_FOUND.0)
}

fn device_info(handle: HANDLE, address: u64) -> Result<BLUETOOTH_DEVICE_INFO, u32> {
    let mut info = BLUETOOTH_DEVICE_INFO { dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32, ..Default::default() };
    unsafe {
        info.Address.Anonymous.ullLong = address;
        let code = BluetoothGetDeviceInfo(Some(handle), &mut info);
        if code == ERROR_SUCCESS.0 {
            Ok(info)
        } else {
            search_device(handle, address).map_err(|_| code)
        }
    }
}

fn set_service(handle: HANDLE, info: &BLUETOOTH_DEVICE_INFO, service: &windows::core::GUID, flags: u32) -> u32 {
    unsafe { BluetoothSetServiceState(Some(handle), info, service, flags) }
}

fn unsupported_service(code: u32) -> bool {
    code == ERROR_NOT_FOUND.0 || code == ERROR_SERVICE_DOES_NOT_EXIST.0
}

fn retry_service_state(code: u32) -> bool {
    code == ERROR_INVALID_PARAMETER.0 || code == E_INVALIDARG
}

fn enable_service(handle: HANDLE, info: &BLUETOOTH_DEVICE_INFO, service: &windows::core::GUID) -> Result<bool, u32> {
    let disabled = set_service(handle, info, service, BLUETOOTH_SERVICE_DISABLE);
    if unsupported_service(disabled) {
        return Ok(false);
    }
    if disabled != ERROR_SUCCESS.0 && !retry_service_state(disabled) {
        return Err(disabled);
    }
    let enabled = set_service(handle, info, service, BLUETOOTH_SERVICE_ENABLE);
    if enabled == ERROR_SUCCESS.0 {
        Ok(true)
    } else if unsupported_service(enabled) {
        Ok(false)
    } else {
        Err(enabled)
    }
}

fn connected(id: &str) -> bool {
    BluetoothDevice::FromIdAsync(&HSTRING::from(id))
        .and_then(|a| a.join())
        .and_then(|d| d.ConnectionStatus())
        .is_ok_and(|status| status.0 == 1)
}

fn wait_for(id: &str, expected: bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if connected(id) == expected {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    connected(id) == expected
}

/// Requests Windows' classic Bluetooth audio services so a paired headset creates its audio endpoints.
fn connect_audio(id: &str) -> Result<(), u32> {
    if connected(id) {
        return Ok(());
    }
    let device = BluetoothDevice::FromIdAsync(&HSTRING::from(id)).and_then(|a| a.join()).map_err(winrt_code)?;
    let address = device.BluetoothAddress().map_err(winrt_code)?;
    let handle = radio()?;
    let info = match device_info(handle, address) {
        Ok(info) => info,
        Err(code) => {
            let _ = unsafe { CloseHandle(handle) };
            return Err(code);
        }
    };
    let mut enabled = false;
    let mut last_error = ERROR_NOT_FOUND.0;
    for service in AUDIO_SERVICES {
        match enable_service(handle, &info, service) {
            Ok(true) => {
                enabled = true;
                break;
            }
            Ok(false) => {}
            Err(code) => last_error = code,
        }
    }
    let _ = unsafe { CloseHandle(handle) };
    if !enabled {
        return Err(last_error);
    }
    wait_for(id, true, CONNECT_TIME).then_some(()).ok_or(ERROR_TIMEOUT.0)
}

fn disconnect_audio(id: &str) -> Result<(), u32> {
    if !connected(id) {
        return Ok(());
    }
    let device = BluetoothDevice::FromIdAsync(&HSTRING::from(id)).and_then(|a| a.join()).map_err(winrt_code)?;
    let address = device.BluetoothAddress().map_err(winrt_code)?;
    let handle = radio()?;
    let info = match device_info(handle, address) {
        Ok(info) => info,
        Err(code) => {
            let _ = unsafe { CloseHandle(handle) };
            return Err(code);
        }
    };
    let mut changed = false;
    let mut last_error = ERROR_NOT_FOUND.0;
    for service in AUDIO_SERVICES {
        let code = set_service(handle, &info, service, BLUETOOTH_SERVICE_DISABLE);
        if code == ERROR_SUCCESS.0 {
            changed = true;
        } else if !unsupported_service(code) && !retry_service_state(code) {
            last_error = code;
        }
    }
    let _ = unsafe { CloseHandle(handle) };
    if !changed {
        return Err(last_error);
    }
    wait_for(id, false, DISCONNECT_TIME).then_some(()).ok_or(ERROR_TIMEOUT.0)
}

fn sort_devices(out: &mut [Dev]) {
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
}

#[derive(Default)]
struct WatcherStop {
    stopped: Mutex<bool>,
    cv: Condvar,
}

fn remember_name(names: &Mutex<BTreeMap<String, String>>, id: String, name: String) {
    if id.is_empty() {
        return;
    }
    let mut all = names.lock().unwrap();
    let slot = all.entry(id).or_default();
    if !name.trim().is_empty() && slot != &name {
        *slot = name;
    }
}

fn remember_device(info: &DeviceInformation, names: &Mutex<BTreeMap<String, String>>, paired: &HashSet<String>) {
    let Ok(id) = info.Id().map(|s| s.to_string()) else { return };
    if id.is_empty() || paired.contains(&id) || info.Pairing().and_then(|p| p.IsPaired()).unwrap_or(false) {
        return;
    }
    remember_name(names, id, info.Name().map(|s| s.to_string()).unwrap_or_default());
}

fn updated_name(update: &DeviceInformationUpdate) -> Option<String> {
    let props = update.Properties().ok()?;
    let value = props.Lookup(&HSTRING::from("System.ItemNameDisplay")).ok()?;
    let name: windows::Foundation::IPropertyValue = value.cast().ok()?;
    name.GetString().ok().map(|s| s.to_string())
}

const ACTIVE_INQUIRY: &str = r#" AND System.Devices.Aep.Bluetooth.IssueInquiry:=System.StructuredQueryType.Boolean#True"#;

fn inquiry_selector(base: &HSTRING) -> HSTRING {
    HSTRING::from(format!("{base}{ACTIVE_INQUIRY}"))
}

fn unpaired_watcher() -> windows::core::Result<windows::Devices::Enumeration::DeviceWatcher> {
    let plain = BluetoothDevice::GetDeviceSelectorFromPairingState(false)?;
    let active = inquiry_selector(&plain);
    DeviceInformation::CreateWatcherAqsFilter(&active).or_else(|_| DeviceInformation::CreateWatcherAqsFilter(&plain))
}

/// Actively watches Bluetooth association endpoints; unlike FindAllAsync this starts discovery of unpaired devices.
fn discover(how_long: Duration, paired: &HashSet<String>) -> windows::core::Result<Vec<Dev>> {
    let watcher = unpaired_watcher()?;
    let names = Arc::new(Mutex::new(BTreeMap::<String, String>::new()));
    let paired = Arc::new(paired.clone());
    let stop = Arc::new(WatcherStop::default());
    {
        let (names, paired) = (Arc::clone(&names), Arc::clone(&paired));
        watcher.Added(&TypedEventHandler::new(move |_, info: windows::core::Ref<DeviceInformation>| {
            if let Some(info) = info.as_ref() {
                remember_device(info, &names, &paired);
            }
            Ok(())
        }))?;
    }
    {
        let names = Arc::clone(&names);
        watcher.Updated(&TypedEventHandler::new(move |_, update: windows::core::Ref<DeviceInformationUpdate>| {
            if let Some(update) = update.as_ref() {
                if let (Ok(id), Some(name)) = (update.Id(), updated_name(update)) {
                    let id = id.to_string();
                    if !name.trim().is_empty() && let Some(slot) = names.lock().unwrap().get_mut(&id) {
                        *slot = name;
                    }
                }
            }
            Ok(())
        }))?;
    }
    {
        let names = Arc::clone(&names);
        watcher.Removed(&TypedEventHandler::new(move |_, update: windows::core::Ref<DeviceInformationUpdate>| {
            if let Some(update) = update.as_ref() {
                if let Ok(id) = update.Id() {
                    names.lock().unwrap().remove(&id.to_string());
                }
            }
            Ok(())
        }))?;
    }
    {
        let stop = Arc::clone(&stop);
        watcher.Stopped(&TypedEventHandler::new(move |_, _: windows::core::Ref<windows::core::IInspectable>| {
            *stop.stopped.lock().unwrap() = true;
            stop.cv.notify_all();
            Ok(())
        }))?;
    }
    watcher.Start()?;
    {
        let stopped = stop.stopped.lock().unwrap();
        let _ = stop.cv.wait_timeout_while(stopped, how_long, |stopped| !*stopped);
    }
    let _ = watcher.Stop();
    {
        let stopped = stop.stopped.lock().unwrap();
        let _ = stop.cv.wait_timeout_while(stopped, Duration::from_secs(2), |stopped| !*stopped);
    }
    let mut out: Vec<Dev> = names.lock().unwrap().iter().map(|(id, name)| Dev { id: id.clone(), name: name.clone(), connected: false }).collect();
    for dev in &mut out {
        if dev.name.trim().is_empty() {
            if let Ok(name) = DeviceInformation::CreateFromIdAsync(&HSTRING::from(&dev.id)).and_then(|a| a.join()).and_then(|i| i.Name()) {
                dev.name = name.to_string();
            }
        }
    }
    out.retain(|d| !d.name.trim().is_empty());
    sort_devices(&mut out);
    Ok(out)
}

/// Switches every radio of that kind (`None`: all radios, which is airplane mode) and re-reads the state.
pub fn set(kind: Option<RadioKind>, on: bool, done: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        for r in radios().into_iter().filter(|r| kind.is_none_or(|k| r.Kind().is_ok_and(|rk| rk == k))) {
            let _ = r.SetStateAsync(if on { RadioState::On } else { RadioState::Off }).and_then(|a| a.join());
        }
        BUSY.store(false, Relaxed);
        refresh(done);
    });
}

pub fn set_bluetooth(on: bool, done: impl FnOnce() + Send + 'static) {
    set(Some(RadioKind::Bluetooth), on, done);
}

pub fn set_airplane(on: bool, done: impl FnOnce() + Send + 'static) {
    // airplane mode: everything off; back from it: Wi-Fi and Bluetooth on (the radios that have a switch of their own)
    std::thread::spawn(move || {
        for r in radios() {
            let kind = r.Kind().ok();
            if on || matches!(kind, Some(RadioKind::WiFi | RadioKind::Bluetooth)) {
                let _ = r.SetStateAsync(if on { RadioState::Off } else { RadioState::On }).and_then(|a| a.join());
            }
        }
        BUSY.store(false, Relaxed);
        refresh(done);
    });
}

/// Looks for devices in range (it takes about ten seconds).
pub fn scan(done: impl FnOnce() + Send + 'static) {
    if with(|s| std::mem::replace(&mut s.scanning, true)) != Some(false) {
        return;
    }
    std::thread::spawn(move || {
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        let paired: HashSet<String> = state().paired.into_iter().map(|d| d.id).collect();
        let (found, err) = match discover(SCAN_TIME, &paired) {
            Ok(found) => (found, None),
            Err(e) => (vec![], Some(tf!("Поиск Bluetooth не удался: {}", "Bluetooth search failed: {}", ja: "Bluetooth の検索に失敗しました: {}", pt: "Falha ao procurar Bluetooth: {}", zh: "蓝牙搜索失败：{}", e.message()))),
        };
        with(|s| {
            s.nearby = found;
            s.scanning = false;
            if let Some(err) = err {
                s.note = err;
            }
        });
        done();
    });
}

fn connection_message(name: &str, connecting: bool, result: Result<(), u32>) -> String {
    match (connecting, result) {
        (true, Ok(())) => tf!("Bluetooth «{}» подключён", "Bluetooth device \"{}\" connected", ja: "Bluetooth「{}」に接続しました", pt: "Dispositivo Bluetooth \"{}\" conectado", zh: "蓝牙设备“{}”已连接", name),
        (false, Ok(())) => tf!("Bluetooth «{}» отключён", "Bluetooth device \"{}\" disconnected", ja: "Bluetooth「{}」を切断しました", pt: "Dispositivo Bluetooth \"{}\" desconectado", zh: "蓝牙设备“{}”已断开", name),
        (true, Err(code)) => tf!("Bluetooth «{}» не подключён (код {})", "Bluetooth device \"{}\" could not connect (code {})", ja: "Bluetooth「{}」に接続できませんでした (コード {})", pt: "Não foi possível conectar o dispositivo Bluetooth \"{}\" (código {})", zh: "蓝牙设备“{}”无法连接（错误码 {}）", name, code),
        (false, Err(code)) => tf!("Bluetooth «{}» не отключён (код {})", "Bluetooth device \"{}\" could not disconnect (code {})", ja: "Bluetooth「{}」を切断できませんでした (コード {})", pt: "Não foi possível desconectar o dispositivo Bluetooth \"{}\" (código {})", zh: "蓝牙设备“{}”无法断开（错误码 {}）", name, code),
    }
}

/// Connects the audio services of a paired classic Bluetooth device.
pub fn connect(id: String, done: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        let name = state().paired.iter().find(|d| d.id == id).map(|d| d.name.clone()).unwrap_or_else(|| id.clone());
        let result = connect_audio(&id);
        with(|s| s.note = connection_message(&name, true, result));
        refresh(|| {});
        done();
    });
}

/// Disconnects the audio services of a paired classic Bluetooth device.
pub fn disconnect(id: String, done: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        let name = state().paired.iter().find(|d| d.id == id).map(|d| d.name.clone()).unwrap_or_else(|| id.clone());
        let result = disconnect_audio(&id);
        with(|s| s.note = connection_message(&name, false, result));
        refresh(|| {});
        done();
    });
}

fn pairing_text(code: i32) -> String {
    match DevicePairingResultStatus(code) {
        DevicePairingResultStatus::Paired => t!("Устройство подключено", "Device paired", ja: "デバイスをペアリングしました", pt: "Dispositivo pareado", zh: "设备已配对").into(),
        DevicePairingResultStatus::AlreadyPaired => t!("Уже сопряжено", "Already paired", ja: "すでにペアリング済みです", pt: "Já pareado", zh: "已配对").into(),
        DevicePairingResultStatus::AuthenticationFailure | DevicePairingResultStatus::AuthenticationNotAllowed => t!("Сопряжение отклонено устройством", "The device refused to pair", ja: "デバイスがペアリングを拒否しました", pt: "O dispositivo recusou o pareamento", zh: "设备拒绝配对").into(),
        DevicePairingResultStatus::RequiredHandlerNotRegistered | DevicePairingResultStatus::RejectedByHandler => t!("Для этого устройства нужен ввод PIN: сопрягите его в параметрах Windows", "This device needs a PIN: pair it in Windows' own settings", ja: "このデバイスには PIN が必要です。Windows の設定でペアリングしてください", pt: "Este dispositivo precisa de um PIN: pareie-o nas configurações do próprio Windows", zh: "此设备需要 PIN：请在 Windows 设置中配对").into(),
        _ => tf!("Не удалось сопрячь (код {})", "Could not pair (code {})", ja: "ペアリングできませんでした (コード {})", pt: "Não foi possível parear (código {})", zh: "无法配对（代码 {}）", code),
    }
}

/// Pairs a device from `nearby`: confirmation and a displayed PIN are accepted here (the PIN is shown in the note so it can be
/// compared with the device); a device that wants a PIN typed in is reported.
pub fn pair(id: String, done: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        let msg = (|| -> windows::core::Result<String> {
            let info = DeviceInformation::CreateFromIdAsync(&HSTRING::from(&id))?.join()?;
            let custom = info.Pairing()?.Custom()?;
            custom.PairingRequested(&TypedEventHandler::new(|_, args: windows::core::Ref<windows::Devices::Enumeration::DevicePairingRequestedEventArgs>| {
                if let Some(a) = args.as_ref() {
                    if a.PairingKind().is_ok_and(|k| k == DevicePairingKinds::ConfirmPinMatch || k == DevicePairingKinds::DisplayPin) {
                        let pin = a.Pin().map(|p| p.to_string()).unwrap_or_default();
                        with(|s| s.note = tf!("PIN: {}  (сравните с устройством)", "PIN: {}  (compare with the device)", ja: "PIN: {}  (デバイスと照合してください)", pt: "PIN: {}  (compare com o dispositivo)", zh: "PIN：{}（与设备比对）", pin));
                    }
                    a.Accept()?;
                }
                Ok(())
            }))?;
            let kinds = DevicePairingKinds::ConfirmOnly | DevicePairingKinds::DisplayPin | DevicePairingKinds::ConfirmPinMatch;
            let r = custom.PairAsync(kinds)?.join()?;
            let status = r.Status()?.0;
            if matches!(DevicePairingResultStatus(status), DevicePairingResultStatus::Paired | DevicePairingResultStatus::AlreadyPaired) {
                match connect_audio(&id) {
                    Ok(()) => Ok(t!("Устройство подключено", "Device connected", ja: "デバイスを接続しました", pt: "Dispositivo conectado", zh: "设备已连接").into()),
                    Err(code) => Ok(tf!("Устройство сопряжено, но подключить его не удалось (код {})", "The device was paired, but could not connect (code {})", ja: "ペアリング済みですが接続できませんでした (コード {})", pt: "O dispositivo foi pareado, mas não foi possível conectá-lo (código {})", zh: "设备已配对，但无法连接（错误码 {}）", code)),
                }
            } else {
                Ok(pairing_text(status))
            }
        })()
        .unwrap_or_else(|e| tf!("Не удалось сопрячь: {}", "Could not pair: {}", ja: "ペアリングできませんでした: {}", pt: "Não foi possível parear: {}", zh: "无法配对：{}", e.message()));
        with(|s| s.note = msg);
        BUSY.store(false, Relaxed);
        refresh(|| {});
        done();
    });
}

/// Removes a paired device.
pub fn unpair(id: String, done: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        let msg = (|| -> windows::core::Result<String> {
            let info = DeviceInformation::CreateFromIdAsync(&HSTRING::from(&id))?.join()?;
            let r = info.Pairing()?.UnpairAsync()?.join()?;
            Ok(if r.Status()? == DeviceUnpairingResultStatus::Unpaired { t!("Устройство удалено", "Device removed", ja: "デバイスを削除しました", pt: "Dispositivo removido", zh: "设备已移除").into() } else { tf!("Не удалось удалить (код {})", "Could not remove (code {})", ja: "削除できませんでした (コード {})", pt: "Não foi possível remover (código {})", zh: "无法移除（代码 {}）", r.Status()?.0) })
        })()
        .unwrap_or_else(|e| tf!("Не удалось удалить: {}", "Could not remove: {}", ja: "削除できませんでした: {}", pt: "Não foi possível remover: {}", zh: "无法移除：{}", e.message()));
        with(|s| s.note = msg);
        BUSY.store(false, Relaxed);
        refresh(|| {});
        done();
    });
}

pub fn take_note() -> Option<String> {
    with(|s| std::mem::take(&mut s.note)).filter(|n| !n.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, connected: bool) -> Dev {
        Dev { id: name.into(), name: name.into(), connected }
    }

    #[test]
    fn nearby_names_are_updated_without_dropping_later_names_on_empty_updates() {
        let names = Mutex::new(BTreeMap::new());
        remember_name(&names, "id".into(), String::new());
        assert_eq!(names.lock().unwrap().get("id").map(String::as_str), Some(""));
        remember_name(&names, "id".into(), "WH-1000XM5".into());
        remember_name(&names, "id".into(), String::new());
        assert_eq!(names.lock().unwrap().get("id").map(String::as_str), Some("WH-1000XM5"));
    }

    #[test]
    fn devices_sort_connected_first_then_case_insensitively() {
        let mut list = [dev("zeta", false), dev("Beta", false), dev("alpha", true), dev("Alpha", false)];
        sort_devices(&mut list);
        assert_eq!(list.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["alpha", "Alpha", "Beta", "zeta"]);
    }

    #[test]
    fn unpaired_watcher_forces_an_active_bluetooth_inquiry() {
        let base = HSTRING::from("System.Devices.Aep.ProtocolId:=\"test\"");
        assert_eq!(inquiry_selector(&base).to_string(), format!("{base}{ACTIVE_INQUIRY}"));
    }

    #[test]
    #[ignore = "requires Bluetooth service and listens for two seconds"]
    fn live_device_watcher_starts_and_stops() {
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        let found = discover(Duration::from_secs(2), &HashSet::new()).expect("DeviceWatcher scan should start and stop cleanly");
        println!("found {} nearby Bluetooth devices", found.len());
    }
}
