//! Llamadas a WinUI que Reactor no publica. Se hacen por su posicion en la interfaz WinRT, que no
//! cambia nunca para un mismo IID (comprobadas en los metadatos de WinUI 1.8).

use core::ffi::c_void;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::ApplicationModel::DataTransfer::{DataPackage, DataPackageOperation};
use windows_collections::IIterable;
use windows::Foundation::{EventHandler, TypedEventHandler};
use windows::Storage::{FileAccessMode, IStorageItem, StorageFile};
use windows::Storage::Streams::IRandomAccessStream;
use windows_core::{AgileReference, GUID, HRESULT, HSTRING, IInspectable, IUnknown, Interface};
use windows_reactor::UiMarshaller;

use crate::store::{self, AttachmentRef};

pub fn owned_file_dialog(dialog: rfd::FileDialog) -> rfd::FileDialog {
    use raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, Win32WindowHandle, WindowHandle};
    use std::num::NonZeroIsize;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;

    struct Owner(NonZeroIsize);

    impl HasWindowHandle for Owner {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            // SAFETY: the dialog is opened from an event on this active WinUI window.
            Ok(unsafe { WindowHandle::borrow_raw(Win32WindowHandle::new(self.0).into()) })
        }
    }

    impl HasDisplayHandle for Owner {
        fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
            Ok(DisplayHandle::windows())
        }
    }

    // SAFETY: reads the active HWND on the calling UI thread.
    match NonZeroIsize::new(unsafe { GetActiveWindow() } as isize) {
        Some(hwnd) => dialog.set_parent(&Owner(hwnd)),
        None => dialog,
    }
}

pub fn confirm_external_link(message: &str) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MessageBoxW};

    let title: Vec<u16> = "Pulse Mail · Revisar enlace".encode_utf16().chain([0]).collect();
    let message: Vec<u16> = message.encode_utf16().chain([0]).collect();
    // Los dos textos UTF-16 terminan en cero y siguen vivos hasta cerrar el aviso.
    unsafe {
        MessageBoxW(GetActiveWindow(), message.as_ptr(), title.as_ptr(), MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING) == IDYES
    }
}

pub fn open_external_link(uri: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let url: Vec<u16> = uri.encode_utf16().chain([0]).collect();
    // Se pasa una URL validada como destino, sin línea de comandos ni argumentos.
    let result = unsafe {
        ShellExecuteW(GetActiveWindow(), std::ptr::null(), url.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL)
    } as isize;
    if result > 32 {
        Ok(())
    } else {
        Err(format!("Windows no pudo abrir el enlace ({result})."))
    }
}

pub fn show_row_menu(items: &[windows_reactor::MenuItemDef]) -> Option<String> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    };

    let mut labels = Vec::new();
    let menu = build_row_menu(items, &mut labels)?;
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: el menú es propio y el HWND corresponde a la ventana que recibe el clic.
    let selected = unsafe {
        let window = GetActiveWindow();
        if window.is_null() || GetCursorPos(&mut point) == 0 {
            return None;
        }
        TrackPopupMenu(menu.0, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            point.x, point.y, 0, window, std::ptr::null())
    };
    let index = usize::try_from(selected).ok()?.checked_sub(1)?;
    labels.get(index).cloned()
}

struct NativeMenu(windows_sys::Win32::UI::WindowsAndMessaging::HMENU);

impl Drop for NativeMenu {
    fn drop(&mut self) {
        // SAFETY: solo se libera el menú propio y sus submenús adjuntos.
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyMenu(self.0) };
    }
}

fn build_row_menu(items: &[windows_reactor::MenuItemDef], labels: &mut Vec<String>) -> Option<NativeMenu> {
    use windows_reactor::MenuItemDef;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING,
    };

    // SAFETY: se crea un menú Win32 vacío.
    let raw = unsafe { CreatePopupMenu() };
    if raw.is_null() {
        return None;
    }
    let menu = NativeMenu(raw);
    for item in items {
        let (flags, id, label, submenu) = match item {
            MenuItemDef::Separator => (MF_SEPARATOR, 0, None, None),
            MenuItemDef::Item { text, is_enabled } => {
                labels.push(text.clone());
                (if *is_enabled { MF_STRING } else { MF_STRING | MF_GRAYED }, labels.len(), Some(text), None)
            }
            MenuItemDef::SubItem { text, children } => {
                let submenu = build_row_menu(children, labels)?;
                (MF_POPUP | MF_STRING, submenu.0 as usize, Some(text), Some(submenu))
            }
        };
        let title = label.map(|text| text.replace('&', "&&").encode_utf16().chain([0]).collect::<Vec<_>>());
        // SAFETY: el texto UTF-16 y el submenú están vivos mientras AppendMenuW los recibe.
        let ok = unsafe { AppendMenuW(raw, flags, id, title.as_ref().map_or(std::ptr::null(), |text| text.as_ptr())) };
        if ok == 0 {
            return None;
        }
        if let Some(submenu) = submenu {
            std::mem::forget(submenu);
        }
    }
    Some(menu)
}

const IUI_ELEMENT: GUID = GUID::from_u128(0xc3c01020_320c_5cf6_9d24_d396bbfa4d8b);
const IFRAMEWORK_ELEMENT: GUID = GUID::from_u128(0xfe08f13d_dc6a_5495_ad44_c2d8d21863b0);
const IDRAG_STARTING_ARGS: GUID = GUID::from_u128(0xad17bace_9613_5666_a31b_79a73fba77cf);
const IDRAG_OPERATION_DEFERRAL: GUID = GUID::from_u128(0x462c1880_fc6a_5035_8abf_564bacb78158);
const SET_CAN_DRAG_SLOT: usize = 6 + 31;
const ADD_DRAG_STARTING_SLOT: usize = 6 + 132;
const PUT_CANCEL_SLOT: usize = 6 + 1;
const GET_DATA_SLOT: usize = 6 + 2;
const PUT_ALLOWED_OPERATIONS_SLOT: usize = 6 + 5;
const GET_DEFERRAL_SLOT: usize = 6 + 6;
const COMPLETE_SLOT: usize = 6;
const PARENT_SLOT: usize = 6 + 48;
const GET_MANIPULATION_MODE_SLOT: usize = 6 + 36;
const SET_MANIPULATION_MODE_SLOT: usize = 6 + 37;
const START_BRING_INTO_VIEW_SLOT: usize = 6 + 217;
const ISCROLL_VIEWER: GUID = GUID::from_u128(0x1dc28c2e_996c_5394_89c3_4dc656b4ad46);
const SCROLL_VERTICAL_OFFSET_SLOT: usize = 45;
const SCROLLABLE_HEIGHT_SLOT: usize = 47;
const ADD_VIEW_CHANGED_SLOT: usize = 74;

windows_core::imp::define_interface!(
    ScrollChangedArgs,
    ScrollChangedArgsVtbl,
    0xbf7bb85b_1d46_5004_a370_ecb626630588
);
#[repr(C)]
pub struct ScrollChangedArgsVtbl {
    base: windows_core::IInspectable_Vtbl,
    is_intermediate: unsafe extern "system" fn(*mut c_void, *mut bool) -> HRESULT,
}
impl windows_core::RuntimeType for ScrollChangedArgs {
    const SIGNATURE: windows_core::imp::ConstBuffer = windows_core::imp::ConstBuffer::from_slice(
        b"rc(Microsoft.UI.Xaml.Controls.ScrollViewerViewChangedEventArgs;{bf7bb85b-1d46-5004-a370-ecb626630588})",
    );
}

/// `ManipulationModes.TranslateX | ManipulationModes.System`: el dedo en horizontal es de la fila y
/// en vertical sigue desplazando la lista. Sin esto, el `ScrollViewer` se queda el contacto y la fila
/// recibe `PointerCanceled` en cuanto el dedo se mueve.
pub const SWIPE_MANIPULATION: u32 = 0x1 | 0x1_0000;

type GetObject = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
type GetU32 = unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT;
type GetF64 = unsafe extern "system" fn(*mut c_void, *mut f64) -> HRESULT;
type SetBool = unsafe extern "system" fn(*mut c_void, bool) -> HRESULT;
type AddHandler = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> HRESULT;
type Call = unsafe extern "system" fn(*mut c_void) -> HRESULT;
type SetU32 = unsafe extern "system" fn(*mut c_void, u32) -> HRESULT;
type SetObject = unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT;

fn query(object: &IInspectable, iid: &GUID) -> Option<IUnknown> {
    let mut raw = std::ptr::null_mut();
    // SAFETY: `query` devuelve una referencia propia, que `from_raw` libera al salir.
    unsafe {
        if object.query(iid, &mut raw).is_err() || raw.is_null() {
            return None;
        }
        Some(IUnknown::from_raw(raw))
    }
}

/// SAFETY: `object` implementa la interfaz cuyo vtable se lee y `slot` es un metodo de esa interfaz.
unsafe fn method(object: &IUnknown, slot: usize) -> *const c_void {
    unsafe {
        let table = *(object.as_raw() as *const *const *const c_void);
        *table.add(slot)
    }
}

/// Las fotos arbitrarias del disco se cargan como un stream de Windows, fuera del hilo de UI.
pub fn local_account_image(path: std::path::PathBuf) -> windows_reactor::Image {
    let mut image = windows_reactor::Image::default();
    image.mounted = Some(windows_reactor::Callback::new(move |element: Option<IInspectable>| {
        let Some((element, ui)) = element.and_then(|element| Some((AgileReference::new(&element).ok()?, ui_marshaller()?))) else {
            return;
        };
        let path = path.clone();
        std::thread::spawn(move || {
            let Some(stream) = storage_file(&path)
                .and_then(|file| file.resolve().ok())
                .and_then(|file| file.OpenAsync(FileAccessMode::Read).ok())
                .and_then(|op| op.join().ok())
                .and_then(|stream| AgileReference::new(&stream).ok())
            else {
                return;
            };
            ui.dispatch(move || {
                if let (Ok(element), Ok(stream)) = (element.resolve(), stream.resolve()) {
                    if let Err(error) = set_account_image_source(&element, &stream) {
                        crate::storage::log_fault("account-image", &error.to_string());
                    }
                }
            });
        });
    }));
    image
}

fn set_account_image_source(element: &IInspectable, stream: &IRandomAccessStream) -> windows_core::Result<()> {
    use windows_core::imp::{FactoryCache, IGenericFactory};

    struct BitmapImage;
    impl windows_core::RuntimeName for BitmapImage {
        const NAME: &'static str = "Microsoft.UI.Xaml.Media.Imaging.BitmapImage";
    }
    static FACTORY: FactoryCache<BitmapImage, IGenericFactory> = FactoryCache::new();
    const IIMAGE: GUID = GUID::from_u128(0x220d3d8d_66de_53a1_a215_ba9c165565ab);
    const IBITMAP_IMAGE: GUID = GUID::from_u128(0x5cc29916_a411_5bc2_a3c5_a00d99a59da8);
    const IBITMAP_SOURCE: GUID = GUID::from_u128(0x8424269d_9b82_534f_8fea_af5b5ef96bf2);
    const IIMAGE_SOURCE: GUID = GUID::from_u128(0x6c2038f6_d6d5_55e9_9b9e_082f12dbff60);
    const PUT_SOURCE: usize = 7;
    const PUT_DECODE_WIDTH: usize = 11;
    const SET_SOURCE_ASYNC: usize = 9;

    let cast = |object, iid| query(object, iid).ok_or_else(|| windows_core::Error::from_hresult(HRESULT(0x80004002_u32 as i32)));
    let target = cast(element, &IIMAGE)?;
    let bitmap: IInspectable = FACTORY.call(|factory| factory.ActivateInstance())?;
    let bitmap_image = cast(&bitmap, &IBITMAP_IMAGE)?;
    let bitmap_source = cast(&bitmap, &IBITMAP_SOURCE)?;
    let image_source = cast(&bitmap, &IIMAGE_SOURCE)?;
    // SAFETY: IBitmapImage.put_DecodePixelWidth(i32), IBitmapSource.SetSourceAsync
    // (IRandomAccessStream, out IAsyncAction), and IImage.put_Source(IImageSource) in WinUI's WinMD.
    unsafe {
        let set_width: unsafe extern "system" fn(*mut c_void, i32) -> HRESULT =
            std::mem::transmute(method(&bitmap_image, PUT_DECODE_WIDTH));
        set_width(bitmap_image.as_raw(), 160).ok()?;
        let load: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(method(&bitmap_source, SET_SOURCE_ASYNC));
        let mut operation = std::ptr::null_mut();
        load(bitmap_source.as_raw(), stream.as_raw(), &mut operation).ok()?;
        if !operation.is_null() {
            drop(IUnknown::from_raw(operation));
        }
        let set_source: SetObject = std::mem::transmute(method(&target, PUT_SOURCE));
        set_source(target.as_raw(), image_source.as_raw()).ok()
    }
}

/// `FrameworkElement.Parent`.
pub fn parent(element: &IInspectable) -> Option<IInspectable> {
    let framework = query(element, &IFRAMEWORK_ELEMENT)?;
    let mut raw = std::ptr::null_mut();
    // SAFETY: firma `get_Parent(out DependencyObject)` de IFrameworkElement.
    unsafe {
        let get: GetObject = std::mem::transmute(method(&framework, PARENT_SLOT));
        if get(framework.as_raw(), &mut raw).is_err() || raw.is_null() {
            return None;
        }
        Some(IInspectable::from_raw(raw))
    }
}

/// Ancho y alto con los que se ha dibujado un control.
pub fn actual_size(element: &IInspectable) -> Option<(f64, f64)> {
    /// `get_ActualWidth` en IFrameworkElement; `get_ActualHeight` va detras.
    const ACTUAL_WIDTH_SLOT: usize = 13;
    let framework = query(element, &IFRAMEWORK_ELEMENT)?;
    let mut size = [0.0_f64; 2];
    for (index, value) in size.iter_mut().enumerate() {
        // SAFETY: firmas `get_ActualWidth(out f64)` y `get_ActualHeight(out f64)`.
        unsafe {
            let get: GetF64 = std::mem::transmute(method(&framework, ACTUAL_WIDTH_SLOT + index));
            get(framework.as_raw(), value).ok().ok()?;
        }
    }
    Some((size[0], size[1]))
}

/// `UIElement.ManipulationMode = mode`. Devuelve el valor que queda puesto.
pub fn set_manipulation_mode(element: &IInspectable, mode: u32) -> Option<u32> {
    let ui = query(element, &IUI_ELEMENT)?;
    // SAFETY: firmas `put_ManipulationMode(u32)` y `get_ManipulationMode(out u32)` de IUIElement.
    unsafe {
        let set: SetU32 = std::mem::transmute(method(&ui, SET_MANIPULATION_MODE_SLOT));
        set(ui.as_raw(), mode).ok().ok()?;
        let get: GetU32 = std::mem::transmute(method(&ui, GET_MANIPULATION_MODE_SLOT));
        let mut current = 0;
        get(ui.as_raw(), &mut current).ok().ok()?;
        Some(current)
    }
}

/// Nombre de la clase WinRT, solo para diagnosticar.
pub fn class_name(element: &IInspectable) -> String {
    element.GetRuntimeClassName().map(|name| String::from_utf16_lossy(&name)).unwrap_or_default()
}

/// Lo que se le pone al padre de un control cuando por fin lo tiene.
#[derive(Clone, Copy, Debug)]
pub enum OnParent {
    Swipe,
    PageAtEnd,
    /// Arrastrable, con la clave de lo que lleva (ver [`set_drag_source`]).
    Drag(u32),
    /// Cinta que se desplaza a lo ancho con la rueda del raton.
    WheelScroll,
    /// Divisor: el cursor pasa a las dos flechas horizontales.
    ResizeCursor,
}

/// Lo que se arrastra.
#[derive(Clone, Debug, PartialEq)]
pub enum DragPayload {
    Attachment(AttachmentRef),
    /// Un correo, para soltarlo en la agenda.
    Message { account_id: String, message_id: String, subject: String },
}

thread_local! {
    static PENDING_PARENT: std::cell::RefCell<Vec<(IInspectable, OnParent, u8)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Intentos antes de dar por desmontado un control que sigue sin padre.
const SWIPE_ATTEMPTS: u8 = 60;

/// Apunta un control recien creado. Su padre todavia no existe: se le pone el modo en
/// [`apply_swipe_modes`], que se encola para cuando Reactor termine de montar el arbol.
pub fn defer_on_parent(element: IInspectable, action: OnParent) {
    PENDING_PARENT.with(|pending| pending.borrow_mut().push((element, action, 0)));
}

/// Devuelve si quedan controles sin padre, para volver a encolarla.
pub fn apply_swipe_modes() -> bool {
    let pending = PENDING_PARENT.with(|pending| std::mem::take(&mut *pending.borrow_mut()));
    let report = std::env::var_os("FLUENT_MAIL_TEST_PAGE").is_some();
    let mut waiting = Vec::new();
    for (element, action, attempts) in pending {
        let Some(row) = parent(&element) else {
            if attempts + 1 < SWIPE_ATTEMPTS {
                waiting.push((element, action, attempts + 1));
            } else if report {
                eprintln!("{action:?} sin padre");
            }
            continue;
        };
        match action {
            OnParent::Swipe => {
                let mode = set_manipulation_mode(&row, SWIPE_MANIPULATION);
                if report {
                    eprintln!("GESTO {} modo {:?} intento {attempts}", class_name(&row), mode);
                }
            }
            OnParent::Drag(id) => {
                let ready = make_draggable(&row, id);
                if report {
                    eprintln!("ARRASTRE {} {ready:?}", class_name(&row));
                }
            }
            OnParent::ResizeCursor => {
                let result = set_resize_cursor(&row);
                if report {
                    eprintln!("CURSOR {result:?}");
                }
            }
            OnParent::WheelScroll => {
                use windows_core::Interface;
                let scroll = std::iter::successors(parent(&row), parent)
                    .take(6)
                    .find_map(|ancestor| ancestor.cast::<crate::menu_bindings::IScrollViewer>().ok());
                match scroll {
                    Some(scroll) => {
                        let result = wheel_to_horizontal(&row, &scroll);
                        if report {
                            eprintln!("RUEDA {result:?}");
                        }
                    }
                    None if attempts + 1 < SWIPE_ATTEMPTS => waiting.push((element, action, attempts + 1)),
                    None => {}
                }
            }
            OnParent::PageAtEnd => {
                let scroll = std::iter::successors(Some(row), parent)
                    .take(8).find_map(|ancestor| query(&ancestor, &ISCROLL_VIEWER));
                if let Some(scroll) = scroll {
                    let result = register_scroll_paging(&scroll);
                    if report {
                        eprintln!("PAGINACIÓN {result:?}");
                    }
                } else if attempts + 1 < SWIPE_ATTEMPTS {
                    waiting.push((element, action, attempts + 1));
                }
            }
        }
    }
    let again = !waiting.is_empty();
    PENDING_PARENT.with(|pending| pending.borrow_mut().extend(waiting));
    again
}

fn set_resize_cursor(element: &IInspectable) -> windows_core::Result<()> {
    use crate::menu_bindings as xaml;
    let cursor = xaml::InputSystemCursor::Create(xaml::InputSystemCursorShape::SizeWestEast)?;
    element.cast::<xaml::IUIElementProtected>()?.SetProtectedCursor(&cursor)
}

/// Cambia el ancho de una columna de la rejilla con varias columnas mas cercana por encima de `inside`.
pub fn set_column_width(inside: &IInspectable, column: u32, width: f64) -> windows_core::Result<()> {
    use crate::menu_bindings as xaml;
    let columns = std::iter::successors(parent(inside), parent)
        .take(8)
        .filter_map(|ancestor| ancestor.cast::<xaml::IGrid>().ok()?.ColumnDefinitions().ok())
        .find(|columns| columns.Size().is_ok_and(|size| size > column))
        .ok_or_else(windows_core::Error::empty)?;
    columns
        .GetAt(column)?
        .cast::<xaml::IColumnDefinition>()?
        .SetWidth(xaml::GridLength { value: width, grid_unit_type: xaml::GridUnitType::Pixel })
}

/// La rueda del raton mueve la cinta a lo ancho cuando no cabe: si no, los botones del final
/// solo se alcanzaban con el dedo. Si cabe entera, la rueda sigue su camino.
fn wheel_to_horizontal(panel: &IInspectable, scroll: &crate::menu_bindings::IScrollViewer) -> windows_core::Result<()> {
    use crate::menu_bindings as xaml;
    use windows_core::Interface;
    let ui: xaml::UIElement = panel.cast()?;
    // Referencia debil: el panel vive dentro del ScrollViewer y no debe retenerlo.
    let scroll = scroll.downgrade()?;
    ui.PointerWheelChanged(move |_, args| {
        let (Some(args), Some(scroll)) = (args.as_ref(), scroll.upgrade()) else { return };
        let Ok(properties) = args.GetCurrentPoint(None::<&xaml::UIElement>).and_then(|point| point.Properties()) else { return };
        if properties.IsHorizontalMouseWheel().unwrap_or(true) {
            return;
        }
        let delta = f64::from(properties.MouseWheelDelta().unwrap_or(0));
        let width = scroll.ScrollableWidth().unwrap_or(0.0);
        if delta == 0.0 || width <= 0.0 {
            return;
        }
        let offset = (scroll.HorizontalOffset().unwrap_or(0.0) - delta).clamp(0.0, width);
        let _ = scroll.ChangeView(Some(offset), None, None);
        let _ = args.SetHandled(true);
    })
    .map(|revoker| {
        revoker.into_token();
    })
}

fn register_scroll_paging(scroll: &IUnknown) -> windows_core::Result<()> {
    let previous = AtomicU64::new(0.0_f64.to_bits());
    let handler = EventHandler::<ScrollChangedArgs>::new(move |sender, args| {
        let Some(args) = args.as_ref() else { return Ok(()) };
        let mut intermediate = true;
        // SAFETY: IScrollViewerViewChangedEventArgs.IsIntermediate es una propiedad booleana.
        unsafe {
            ((args.vtable().is_intermediate)(args.as_raw(), &mut intermediate)).ok()?;
        }
        if intermediate {
            return Ok(());
        }
        let Some(scroll) = sender.as_ref().and_then(|sender| query(sender, &ISCROLL_VIEWER)) else {
            return Ok(());
        };
        let (mut offset, mut height) = (0.0, 0.0);
        // SAFETY: IScrollViewer expone ambas propiedades como Double en estos slots.
        unsafe {
            let get_offset: GetF64 = std::mem::transmute(method(&scroll, SCROLL_VERTICAL_OFFSET_SLOT));
            let get_height: GetF64 = std::mem::transmute(method(&scroll, SCROLLABLE_HEIGHT_SLOT));
            get_offset(scroll.as_raw(), &mut offset).ok()?;
            get_height(scroll.as_raw(), &mut height).ok()?;
        }
        let last = f64::from_bits(previous.swap(offset.to_bits(), Ordering::Relaxed));
        if offset > last && height - offset < 160.0 {
            store::load_more_near_end();
        }
        Ok(())
    });
    let mut token = 0;
    // SAFETY: IScrollViewer.ViewChanged recibe EventHandler<ScrollViewerViewChangedEventArgs>.
    // El control conserva el delegado y lo libera al desmontarse.
    unsafe {
        let add: AddHandler = std::mem::transmute(method(scroll, ADD_VIEW_CHANGED_SLOT));
        add(scroll.as_raw(), handler.as_raw(), &mut token).ok()
    }
}

// ---------- Arrastrar un adjunto fuera de su correo ----------

struct PendingDrag {
    args: IUnknown,
    data: DataPackage,
    deferral: IUnknown,
}

thread_local! {
    /// Adjunto que lleva cada control arrastrable.
    static DRAG_SOURCES: RefCell<HashMap<u32, DragPayload>> = RefCell::default();
    /// Arrastres a la espera de que el archivo este en disco.
    static PENDING_DRAGS: RefCell<HashMap<u64, PendingDrag>> = RefCell::default();
    static UI: RefCell<Option<UiMarshaller>> = const { RefCell::new(None) };
    /// Elemento de WinUI de cada fila arrastrable: el menu contextual se abre sobre el.
    static MENU_ANCHORS: RefCell<HashMap<u32, IInspectable>> = RefCell::default();
}

pub fn set_menu_anchor(id: u32, element: IInspectable) {
    MENU_ANCHORS.with(|anchors| anchors.borrow_mut().insert(id, element));
}

/// El elemento de la fila de ese correo o, sin correo, cualquiera de la ventana principal.
pub fn menu_anchor(message: Option<(&str, &str)>) -> Option<IInspectable> {
    let id = DRAG_SOURCES.with(|sources| {
        let sources = sources.borrow();
        match message {
            Some((account, message)) => sources
                .iter()
                .find(|(_, payload)| matches!(payload, DragPayload::Message { account_id, message_id, .. }
                    if account_id == account && message_id == message))
                .map(|(id, _)| *id),
            None => MENU_ANCHORS.with(|anchors| anchors.borrow().keys().next().copied()),
        }
    })?;
    MENU_ANCHORS.with(|anchors| anchors.borrow().get(&id).cloned())
}

/// Desplaza la lista lo justo para que se vea la fila de ese correo (al moverse con el teclado).
pub fn show_message_row(account_id: &str, message_id: &str) {
    let Some(ui) = menu_anchor(Some((account_id, message_id))).and_then(|row| query(&row, &IUI_ELEMENT)) else {
        return;
    };
    // SAFETY: firma `StartBringIntoView()` de IUIElement, sin parametros.
    unsafe {
        let show: Call = std::mem::transmute(method(&ui, START_BRING_INTO_VIEW_SLOT));
        let _ = show(ui.as_raw());
    }
}

/// Posicion del cursor dentro de la ventana activa, en pixeles fisicos.
pub fn cursor_in_active_window() -> Option<(i32, i32)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    // SAFETY: solo se leen la posicion del cursor y la ventana activa de este hilo.
    unsafe {
        let mut point = POINT { x: 0, y: 0 };
        let window = GetActiveWindow();
        if window.is_null() || GetCursorPos(&mut point) == 0 || ScreenToClient(window, &mut point) == 0 {
            return None;
        }
        Some((point.x, point.y))
    }
}

/// Para volver al hilo de la interfaz desde una descarga.
pub fn remember_ui(marshaller: UiMarshaller) {
    UI.with(|ui| *ui.borrow_mut() = Some(marshaller));
}

pub fn ui_marshaller() -> Option<UiMarshaller> {
    UI.with(|ui| ui.borrow().clone())
}

pub fn set_drag_source(id: u32, payload: DragPayload) {
    DRAG_SOURCES.with(|sources| sources.borrow_mut().insert(id, payload));
}

pub fn clear_drag_source(id: u32) {
    DRAG_SOURCES.with(|sources| sources.borrow_mut().remove(&id));
    MENU_ANCHORS.with(|anchors| anchors.borrow_mut().remove(&id));
}

/// `UIElement.CanDrag = true` y `DragStarting += ...`.
fn make_draggable(element: &IInspectable, id: u32) -> Option<()> {
    let ui = query(element, &IUI_ELEMENT)?;
    let handler = TypedEventHandler::<IInspectable, IInspectable>::new(move |_, args| {
        if let Some(args) = args.as_ref() {
            start_drag(args, id);
        }
        Ok(())
    });
    let mut token = 0;
    // SAFETY: firmas `put_CanDrag(boolean)` y `add_DragStarting(handler, out token)` de IUIElement.
    // El delegado de WinUI tiene la misma forma: dos objetos WinRT, que aqui se reciben sin tipo.
    unsafe {
        let add: AddHandler = std::mem::transmute(method(&ui, ADD_DRAG_STARTING_SLOT));
        add(ui.as_raw(), handler.as_raw(), &mut token).ok().ok()?;
        let set: SetBool = std::mem::transmute(method(&ui, SET_CAN_DRAG_SLOT));
        set(ui.as_raw(), true).ok().ok()
    }
}

/// Retiene el inicio del arrastre hasta tener el archivo: asi se puede soltar en otro correo, en el
/// Explorador o en cualquier aplicacion.
fn start_drag(args: &IInspectable, id: u32) {
    let Some(payload) = DRAG_SOURCES.with(|sources| sources.borrow().get(&id).cloned()) else {
        return;
    };
    let Some(args) = query(args, &IDRAG_STARTING_ARGS) else {
        return;
    };
    let attachment = match payload {
        DragPayload::Attachment(attachment) => attachment,
        DragPayload::Message { account_id, message_id, subject } => {
            start_message_drag(&args, account_id, message_id, subject);
            return;
        }
    };
    let Some(ui) = ui_marshaller() else {
        return;
    };
    let mut data = std::ptr::null_mut();
    let mut deferral = std::ptr::null_mut();
    // SAFETY: firmas `put_AllowedOperations(u32)`, `get_Data(out DataPackage)` y
    // `GetDeferral(out DragOperationDeferral)` de IDragStartingEventArgs.
    let pending = unsafe {
        let allow: SetU32 = std::mem::transmute(method(&args, PUT_ALLOWED_OPERATIONS_SLOT));
        let _ = allow(args.as_raw(), DataPackageOperation::Copy.0);
        let get_data: GetObject = std::mem::transmute(method(&args, GET_DATA_SLOT));
        if get_data(args.as_raw(), &mut data).is_err() || data.is_null() {
            return;
        }
        let data = DataPackage::from_raw(data);
        let get_deferral: GetObject = std::mem::transmute(method(&args, GET_DEFERRAL_SLOT));
        if get_deferral(args.as_raw(), &mut deferral).is_err() || deferral.is_null() {
            return;
        }
        let deferral = IInspectable::from_raw(deferral);
        let Some(deferral) = query(&deferral, &IDRAG_OPERATION_DEFERRAL) else {
            return;
        };
        PendingDrag { args, data, deferral }
    };
    let _ = pending.data.SetRequestedOperation(DataPackageOperation::Copy);

    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    PENDING_DRAGS.with(|drags| drags.borrow_mut().insert(serial, pending));
    store::prepare_attachment(attachment, move |result| {
        let file = result.ok().and_then(|path| storage_file(&path));
        ui.dispatch(move || finish_drag(serial, file));
    });
}

/// Un correo viaja como su asunto (lo que pegaria cualquier otra aplicacion); la agenda reconoce
/// que es el que se esta arrastrando y lo convierte en tarea.
fn start_message_drag(args: &IUnknown, account_id: String, message_id: String, subject: String) {
    let mut data = std::ptr::null_mut();
    // SAFETY: firmas `put_AllowedOperations(u32)` y `get_Data(out DataPackage)` de IDragStartingEventArgs.
    let data = unsafe {
        let allow: SetU32 = std::mem::transmute(method(args, PUT_ALLOWED_OPERATIONS_SLOT));
        let _ = allow(args.as_raw(), DataPackageOperation::Copy.0);
        let get_data: GetObject = std::mem::transmute(method(args, GET_DATA_SLOT));
        if get_data(args.as_raw(), &mut data).is_err() || data.is_null() {
            return;
        }
        DataPackage::from_raw(data)
    };
    let text = store::begin_message_drag(account_id, message_id, &subject);
    let _ = data.SetRequestedOperation(DataPackageOperation::Copy);
    let _ = data.SetText(&HSTRING::from(text));
}

pub fn storage_file(path: &std::path::Path) -> Option<AgileReference<StorageFile>> {
    // Este hilo usa el apartamento compartido, que debe seguir vivo mientras dure el arrastre.
    static SHARED_APARTMENT: std::sync::Once = std::sync::Once::new();
    SHARED_APARTMENT.call_once(|| {
        let mut cookie = std::ptr::null_mut();
        // SAFETY: `cookie` es un destino valido; el uso se mantiene hasta que termina el proceso.
        unsafe { windows_sys::Win32::System::Com::CoIncrementMTAUsage(&mut cookie) };
    });
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str()))
        .and_then(|operation| operation.join())
        .and_then(|file| AgileReference::new(&file));
    if let Err(error) = &file {
        crate::storage::log_fault("drag", &format!("{error:?}"));
    }
    file.ok()
}

fn put_file(data: &DataPackage, file: &AgileReference<StorageFile>) -> bool {
    file.resolve()
        .and_then(|file| file.cast::<IStorageItem>())
        .and_then(|item| data.SetStorageItems(&IIterable::<IStorageItem>::from(vec![Some(item)]), true))
        .is_ok()
}

/// Entrega el archivo y deja que el arrastre empiece, o lo cancela si no se pudo preparar.
fn finish_drag(serial: u64, file: Option<AgileReference<StorageFile>>) {
    let Some(pending) = PENDING_DRAGS.with(|drags| drags.borrow_mut().remove(&serial)) else {
        return;
    };
    let delivered = file.is_some_and(|file| put_file(&pending.data, &file));
    // SAFETY: firmas `put_Cancel(boolean)` de IDragStartingEventArgs y `Complete()` del aplazamiento.
    unsafe {
        if !delivered {
            let cancel: SetBool = std::mem::transmute(method(&pending.args, PUT_CANCEL_SLOT));
            let _ = cancel(pending.args.as_raw(), true);
        }
        let complete: Call = std::mem::transmute(method(&pending.deferral, COMPLETE_SLOT));
        let _ = complete(pending.deferral.as_raw());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragged_file_reaches_the_data_package() {
        let path = std::env::temp_dir().join(format!("fluent-arrastre-{}.txt", std::process::id()));
        std::fs::write(&path, b"contenido").expect("archivo");
        let for_thread = path.clone();
        let file = std::thread::spawn(move || storage_file(&for_thread)).join().expect("hilo").expect("archivo");
        let data = DataPackage::new().expect("paquete");
        assert!(put_file(&data, &file));
        let items = data.GetView().and_then(|view| view.GetStorageItemsAsync()).and_then(|items| items.join()).expect("items");
        assert_eq!(items.Size().expect("total"), 1);
        assert_eq!(items.GetAt(0).and_then(|item| item.Path()).expect("ruta"), path.display().to_string());
        std::fs::remove_file(&path).expect("limpieza");
    }
}
