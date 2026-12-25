//! Exchanging pictures with other programs: drops from browsers and folders, dragging out, and the clipboard.

use crate::picture::Picture;
use crate::web;
use crate::winutil::wide;
use anyhow::{Context, Result, anyhow};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use windows::core::*;

/// Something another program handed over. Several of these may describe the same picture, best one first.
#[derive(Debug)]
pub enum Offer {
    File(PathBuf),
    /// Content of a picture file and its name.
    Data(Vec<u8>, String),
    /// A web address or an embedded picture.
    Address(String),
}

impl Offer {
    /// May download, so never call this on the interface thread.
    pub fn open(&self) -> Result<(Picture, String)> {
        Ok(match self {
            Offer::File(p) => (Picture::load(p)?, stem(&p.to_string_lossy())),
            Offer::Data(d, n) => (Picture::decode(d)?, stem(n)),
            Offer::Address(u) => (web::picture(u)?, web::name_from(u).unwrap_or_default()),
        })
    }
}

fn stem(name: &str) -> String {
    let p = Path::new(name);
    crate::settings::clean_name(&p.file_stem().unwrap_or_default().to_string_lossy())
}

/// Pictures handed over at once. Every entry is one picture with all ways to get it.
pub type Offers = Vec<Vec<Offer>>;

/// Opens whatever works first. If nothing does, the first problem is the most telling one.
pub fn open_best(ways: &[Offer]) -> Result<(Picture, String)> {
    let mut first = None;
    for w in ways {
        match w.open() {
            Ok(r) => return Ok(r),
            Err(e) => first = first.or(Some(e)),
        }
    }
    Err(first.unwrap_or_else(|| anyhow!("there is no picture in it")))
}

fn format(name: PCWSTR) -> u16 {
    unsafe { RegisterClipboardFormatW(name) as u16 }
}

fn request(format: u16, index: i32) -> FORMATETC {
    FORMATETC { cfFormat: format, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: index, tymed: (TYMED_HGLOBAL.0 | TYMED_ISTREAM.0) as u32 }
}

fn offers_format(d: &IDataObject, f: u16) -> bool {
    unsafe { d.QueryGetData(&request(f, -1)) == S_OK }
}

const MAX_BYTES: usize = 512 << 20;

fn bytes(d: &IDataObject, format: u16, index: i32) -> Option<Vec<u8>> {
    unsafe {
        let mut m = d.GetData(&request(format, index)).ok()?;
        let r = match TYMED(m.tymed as i32) {
            TYMED_HGLOBAL => {
                let h = m.u.hGlobal;
                let (p, n) = (GlobalLock(h) as *const u8, GlobalSize(h));
                let v = (!p.is_null() && n <= MAX_BYTES).then(|| std::slice::from_raw_parts(p, n).to_vec());
                let _ = GlobalUnlock(h);
                v
            }
            TYMED_ISTREAM => (*m.u.pstm).as_ref().and_then(|s| {
                let _ = s.Seek(0, STREAM_SEEK_SET, None);
                let (mut all, mut part) = (vec![], vec![0u8; 1 << 16]);
                loop {
                    let mut n = 0;
                    if s.Read(part.as_mut_ptr() as *mut _, part.len() as u32, Some(&mut n)).is_err() {
                        return None;
                    }
                    if n == 0 || all.len() > MAX_BYTES {
                        return Some(all);
                    }
                    all.extend_from_slice(&part[..n as usize]);
                }
            }),
            _ => None,
        };
        ReleaseStgMedium(&mut m);
        r
    }
}

fn text16(b: &[u8]) -> String {
    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
    String::from_utf16_lossy(&w)
}

fn files(b: &[u8]) -> Vec<PathBuf> {
    let Some(at) = b.get(..4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize) else { return vec![] };
    if b.get(16..20) != Some(&[1, 0, 0, 0]) || at > b.len() {
        return vec![];
    }
    let w: Vec<u16> = b[at..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    w.split(|c| *c == 0).take_while(|s| !s.is_empty()).map(|s| PathBuf::from(String::from_utf16_lossy(s))).collect()
}

/// Names of files that exist only inside the other program, such as a picture on a web page.
fn virtual_files(b: &[u8]) -> Vec<String> {
    let size = size_of::<FILEDESCRIPTORW>();
    let n = b.get(..4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    // The name is the last field, with room for 260 characters.
    (0..n).map_while(|i| b.get(4 + i * size + size - 520..4 + (i + 1) * size)).map(text16).collect()
}

/// Adds the file header that a bitmap lacks while it is on the clipboard.
fn bitmap_file(b: &[u8]) -> Option<Vec<u8>> {
    let n32 = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let (head, bits, kind, used) = (n32(0)?, u16::from_le_bytes(b.get(14..16)?.try_into().ok()?), n32(16)?, n32(32)?);
    let masks = if head == 40 && kind == 3 { 12 } else { 0 };
    let colours = if used > 0 { used.min(256) } else if bits <= 8 { 1 << bits } else { 0 };
    let mut o = b"BM".to_vec();
    o.extend((14 + b.len() as u32).to_le_bytes());
    o.extend([0; 4]);
    o.extend((14 + head + masks + colours * 4).to_le_bytes());
    o.extend_from_slice(b);
    Some(o)
}

/// Takes everything useful out of a drop or the clipboard.
pub fn read(d: &IDataObject) -> Offers {
    if let Some(b) = bytes(d, CF_HDROP.0, -1) {
        let f = files(&b);
        if !f.is_empty() {
            return f.into_iter().filter(|p| p.is_file()).map(|p| vec![Offer::File(p)]).collect();
        }
    }
    let link = |n: &str| [".url", ".html", ".htm", ".mhtml"].iter().any(|e| n.to_ascii_lowercase().ends_with(e));
    let mut inner: Vec<Offer> = bytes(d, format(CFSTR_FILEDESCRIPTORW), -1)
        .map(|b| virtual_files(&b))
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .filter(|(_, n)| !link(n))
        .take(100)
        .filter_map(|(i, n)| Some(Offer::Data(bytes(d, format(CFSTR_FILECONTENTS), i as i32)?, n)))
        .collect();
    if inner.len() > 1 {
        return inner.into_iter().map(|o| vec![o]).collect();
    }
    if let Some(b) = bytes(d, format(w!("PNG")), -1) {
        inner.push(Offer::Data(b, String::new()));
    }
    for f in [CF_DIBV5, CF_DIB] {
        if let Some(b) = bytes(d, f.0, -1).and_then(|b| bitmap_file(&b)) {
            inner.push(Offer::Data(b, String::new()));
        }
    }
    let html = bytes(d, format(w!("HTML Format")), -1).and_then(|b| web::dragged_picture(&String::from_utf8_lossy(&b)));
    // A link around the picture leads elsewhere, so the picture itself comes first.
    inner.extend(html.map(Offer::Address));
    for f in [format(CFSTR_INETURLW), CF_UNICODETEXT.0] {
        if let Some(u) = bytes(d, f, -1).map(|b| text16(&b)).filter(|u| web::is_web(u.trim()) && !u.trim().contains(char::is_whitespace)) {
            inner.push(Offer::Address(u.trim().to_string()));
        }
    }
    if inner.is_empty() { vec![] } else { vec![inner] }
}

fn useful(d: &IDataObject) -> bool {
    [CF_HDROP.0, format(CFSTR_FILEDESCRIPTORW), format(w!("PNG")), CF_DIBV5.0, CF_DIB.0, format(CFSTR_INETURLW), format(w!("HTML Format")), CF_UNICODETEXT.0]
        .iter()
        .any(|f| offers_format(d, *f))
}

pub fn read_clipboard() -> Offers {
    unsafe { OleGetClipboard() }.map(|d| read(&d)).unwrap_or_default()
}

thread_local! {
    /// Our own pictures are on their way out. They must not come back in when dropped on our window.
    static DRAGGING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LATER: RefCell<Vec<Box<dyn FnOnce(HWND)>>> = const { RefCell::new(vec![]) };
}

pub enum DropEvent {
    /// Something usable hovers over the window, or no longer does.
    Over(bool),
    Dropped(Offers),
}

#[implement(IDropTarget)]
struct Target {
    tell: Rc<dyn Fn(DropEvent)>,
    fine: std::cell::Cell<bool>,
}

impl Target_Impl {
    fn answer(&self, effect: *mut DROPEFFECT) {
        // The other program lists what it allows. Links are all some browsers offer for pictures.
        unsafe {
            let allowed = *effect;
            *effect = if !self.fine.get() {
                DROPEFFECT_NONE
            } else if allowed.contains(DROPEFFECT_COPY) {
                DROPEFFECT_COPY
            } else if allowed.contains(DROPEFFECT_LINK) {
                DROPEFFECT_LINK
            } else {
                DROPEFFECT_NONE
            };
        }
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, d: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<(), Error> {
        self.fine.set(!DRAGGING.get() && d.as_ref().is_some_and(useful));
        self.answer(effect);
        (self.tell)(DropEvent::Over(self.fine.get()));
        Ok(())
    }

    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<(), Error> {
        self.answer(effect);
        Ok(())
    }

    fn DragLeave(&self) -> Result<(), Error> {
        (self.tell)(DropEvent::Over(false));
        Ok(())
    }

    fn Drop(&self, d: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<(), Error> {
        self.answer(effect);
        (self.tell)(DropEvent::Over(false));
        if let (true, Some(d)) = (self.fine.get(), d.as_ref()) {
            // The other program may forget everything once this returns, so read it all now.
            (self.tell)(DropEvent::Dropped(read(d)));
        }
        Ok(())
    }
}

/// Lets a window receive drops. The window needs winit's own drop handling turned off.
pub fn receive_drops(h: HWND, tell: Rc<dyn Fn(DropEvent)>) -> Result<()> {
    unsafe {
        OleInitialize(None)?;
        let t: IDropTarget = Target { tell, fine: Default::default() }.into();
        RegisterDragDrop(h, &t)?;
        let _ = SetWindowSubclass(h, Some(later_proc), 1, 0);
    }
    Ok(())
}

const RUN_LATER: u32 = WM_APP + 0x51;

unsafe extern "system" fn later_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    if msg == RUN_LATER {
        for f in LATER.take() {
            f(h);
        }
        return LRESULT(0);
    }
    unsafe { DefSubclassProc(h, msg, w, l) }
}

/// Lets other programs take these files. `picture` follows the pointer. `done` learns whether they were taken.
///
/// Windows handles messages itself until the mouse button is released. Started directly from a mouse event, that
/// would freeze our window, so it starts from a message of its own.
pub fn drag_out(h: HWND, files: Vec<PathBuf>, picture: Picture, done: impl FnOnce(Result<bool>) + 'static) {
    LATER.with_borrow_mut(|l| {
        l.push(Box::new(move |h| {
            DRAGGING.set(true);
            let r = drag_now(h, &files, &picture);
            DRAGGING.set(false);
            done(r);
        }))
    });
    unsafe {
        let _ = PostMessageW(Some(h), RUN_LATER, WPARAM(0), LPARAM(0));
    }
}

/// The files as Explorer would hand them over, which every program understands.
pub fn data_object(files: &[PathBuf]) -> Result<IDataObject> {
    unsafe {
        let mut ids: Vec<*mut Common::ITEMIDLIST> = vec![];
        for f in files {
            let mut id = std::ptr::null_mut();
            // This function only understands complete paths with backslashes.
            let f = std::path::absolute(f)?;
            if SHParseDisplayName(PCWSTR(wide(&f.to_string_lossy()).as_ptr()), None, &mut id, 0, None).is_ok() {
                ids.push(id);
            }
        }
        let r = if ids.is_empty() {
            Err(anyhow!("the files are gone"))
        } else {
            let c: Vec<_> = ids.iter().map(|i| *i as *const _).collect();
            SHCreateShellItemArrayFromIDLists(&c).and_then(|a| a.BindToHandler::<_, IDataObject>(None, &BHID_DataObject)).map_err(Into::into)
        };
        for i in ids {
            CoTaskMemFree(Some(i as *const _));
        }
        r
    }
}

fn drag_now(h: HWND, files: &[PathBuf], picture: &Picture) -> Result<bool> {
    let d = data_object(files)?;
    unsafe {
        if let Ok(b) = hbitmap(picture) {
            let i = SHDRAGIMAGE {
                sizeDragImage: SIZE { cx: picture.w as i32, cy: picture.h as i32 },
                ptOffset: POINT { x: picture.w as i32 / 2, y: picture.h as i32 / 2 },
                hbmpDragImage: b,
                crColorKey: COLORREF(0xffff_ffff),
            };
            let set = CoCreateInstance::<_, IDragSourceHelper>(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).and_then(|s| s.InitializeFromBitmap(&i, &d));
            if set.is_err() {
                let _ = DeleteObject(b.into());
            }
        }
        let e = SHDoDragDrop(Some(h), &d, None, DROPEFFECT_COPY)?;
        Ok(e != DROPEFFECT_NONE)
    }
}

fn hbitmap(p: &Picture) -> Result<HBITMAP> {
    let head = BITMAPINFOHEADER { biSize: 40, biWidth: p.w as i32, biHeight: -(p.h as i32), biPlanes: 1, biBitCount: 32, ..Default::default() };
    unsafe {
        let mut bits = std::ptr::null_mut();
        let b = CreateDIBSection(None, &BITMAPINFO { bmiHeader: head, ..Default::default() }, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let o = std::slice::from_raw_parts_mut(bits as *mut u8, p.px.len());
        for (o, c) in o.chunks_exact_mut(4).zip(p.px.chunks_exact(4)) {
            // Slightly see-through, so that the target stays visible.
            let a = c[3] as u32 * 210 / 255;
            let m = |v: u8| (v as u32 * a / 255) as u8;
            o.copy_from_slice(&[m(c[2]), m(c[1]), m(c[0]), a as u8]);
        }
        Ok(b)
    }
}

struct Open;

impl Open {
    /// Another program may hold the clipboard for a moment, so try a few times.
    fn new() -> Result<Open> {
        for _ in 0..20 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                let open = Open;
                unsafe { EmptyClipboard()? };
                return Ok(open);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Err(anyhow!("another program is blocking the clipboard"))
    }

    fn put(&self, format: u32, data: &[u8]) -> Result<()> {
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE, data.len())?;
            let p = GlobalLock(h) as *mut u8;
            if p.is_null() {
                let _ = GlobalFree(Some(h));
                return Err(anyhow!("out of memory"));
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            let _ = GlobalUnlock(h);
            if let Err(e) = SetClipboardData(format, Some(HANDLE(h.0))) {
                let _ = GlobalFree(Some(h));
                return Err(e.into());
            }
        }
        Ok(())
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

/// Bitmap for programs that do not know PNG. The version 5 keeps the transparency, the older one is on white.
fn dib(p: &Picture, v5: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(124 + p.px.len());
    if v5 {
        let h = BITMAPV5HEADER {
            bV5Size: size_of::<BITMAPV5HEADER>() as u32,
            bV5Width: p.w as i32,
            bV5Height: p.h as i32,
            bV5Planes: 1,
            bV5BitCount: 32,
            bV5Compression: BI_BITFIELDS,
            bV5SizeImage: p.w * p.h * 4,
            bV5RedMask: 0x00ff_0000,
            bV5GreenMask: 0x0000_ff00,
            bV5BlueMask: 0x0000_00ff,
            bV5AlphaMask: 0xff00_0000,
            bV5CSType: 0x7352_4742, // "sRGB"
            bV5Intent: 4,
            ..Default::default()
        };
        out.extend_from_slice(unsafe { std::slice::from_raw_parts(&h as *const _ as *const u8, size_of::<BITMAPV5HEADER>()) });
    } else {
        let h = BITMAPINFOHEADER { biSize: 40, biWidth: p.w as i32, biHeight: p.h as i32, biPlanes: 1, biBitCount: 32, biSizeImage: p.w * p.h * 4, ..Default::default() };
        out.extend_from_slice(unsafe { std::slice::from_raw_parts(&h as *const _ as *const u8, 40) });
    }
    let white;
    let src = if v5 {
        p
    } else {
        white = p.on([255; 3]);
        &white
    };
    for row in src.px.chunks_exact(p.w as usize * 4).rev() {
        for c in row.chunks_exact(4) {
            out.extend_from_slice(&[c[2], c[1], c[0], c[3]]);
        }
    }
    out
}

pub fn copy_picture(p: &Picture) -> Result<()> {
    let (png, old, new) = (p.png()?, dib(p, false), dib(p, true));
    let c = Open::new()?;
    c.put(format(w!("PNG")) as u32, &png)?;
    c.put(CF_DIBV5.0 as u32, &new)?;
    c.put(CF_DIB.0 as u32, &old)
}

/// Copies files the way Explorer does.
pub fn copy_files(files: &[PathBuf]) -> Result<()> {
    let head = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, fWide: true.into(), ..Default::default() };
    let mut data = unsafe { std::slice::from_raw_parts(&head as *const _ as *const u8, size_of::<DROPFILES>()) }.to_vec();
    for f in files {
        data.extend(wide(f.to_str().context("unusual characters in the file name")?).into_iter().flat_map(|c| c.to_le_bytes()));
    }
    data.extend([0, 0]);
    let c = Open::new()?;
    c.put(CF_HDROP.0 as u32, &data)?;
    c.put(format(CFSTR_PREFERREDDROPEFFECT) as u32, &1u32.to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Picture {
        Picture { w: 2, h: 2, px: vec![255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 255, 9, 9, 9, 0] }
    }

    #[test]
    fn bitmaps_survive_the_round_trip() {
        let p = sample();
        let back = Picture::decode(&bitmap_file(&dib(&p, true)).unwrap()).unwrap();
        assert_eq!(back, p);
        let flat = Picture::decode(&bitmap_file(&dib(&p, false)).unwrap()).unwrap();
        assert_eq!((&flat.px[..4], &flat.px[12..15]), (&[255, 0, 0, 255][..], &[255, 255, 255][..]));
        assert!(bitmap_file(&[1, 2, 3]).is_none());
    }

    #[test]
    fn explorer_style_objects_can_be_read_back() {
        unsafe { OleInitialize(None).unwrap() };
        let dir = std::env::temp_dir().join(format!("br_exchange_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files = [dir.join("a cat.png"), dir.join("ü.png")];
        for f in &files {
            sample().save(f).unwrap();
        }
        let got = read(&data_object(&files).unwrap());
        assert_eq!(got.len(), 2);
        let mut names: Vec<String> = got.iter().map(|w| open_best(w).unwrap()).map(|(p, n)| {
            assert_eq!(p, sample());
            n
        }).collect();
        names.sort();
        assert_eq!(names, ["a cat", "ü"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Pretends to be a browser that hands over a picture from a web page.
    #[implement(IDataObject)]
    struct Browser {
        with_content: bool,
    }

    impl IDataObject_Impl for Browser_Impl {
        fn GetData(&self, f: *const FORMATETC) -> Result<STGMEDIUM, Error> {
            let f = unsafe { &*f };
            let data = if self.with_content && f.cfFormat == format(CFSTR_FILEDESCRIPTORW) {
                let mut d = FILEDESCRIPTORW::default();
                let mut name = [0u16; 260];
                for (o, c) in name.iter_mut().zip("red panda.webp".encode_utf16()) {
                    *o = c;
                }
                d.cFileName = name;
                let mut v = 1u32.to_le_bytes().to_vec();
                v.extend_from_slice(unsafe { std::slice::from_raw_parts(&d as *const _ as *const u8, size_of::<FILEDESCRIPTORW>()) });
                v
            } else if self.with_content && f.cfFormat == format(CFSTR_FILECONTENTS) && f.lindex == 0 {
                sample().png().unwrap()
            } else if f.cfFormat == format(CFSTR_INETURLW) {
                "https://a.org/article\0".encode_utf16().flat_map(|c| c.to_le_bytes()).collect()
            } else if f.cfFormat == format(w!("HTML Format")) {
                b"Version:0.9\r\nSourceURL:https://a.org/\r\n<a href=\"/article\"><img src=\"/pics/x.png\"></a>".to_vec()
            } else {
                return Err(DV_E_FORMATETC.into());
            };
            unsafe {
                let h = GlobalAlloc(GMEM_MOVEABLE, data.len())?;
                std::ptr::copy_nonoverlapping(data.as_ptr(), GlobalLock(h) as *mut u8, data.len());
                let _ = GlobalUnlock(h);
                Ok(STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: h }, pUnkForRelease: Default::default() })
            }
        }
        fn QueryGetData(&self, f: *const FORMATETC) -> HRESULT {
            if self.GetData(f).is_ok() { S_OK } else { DV_E_FORMATETC }
        }
        fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> Result<(), Error> {
            Err(E_NOTIMPL.into())
        }
        fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, _: *mut FORMATETC) -> HRESULT {
            E_NOTIMPL
        }
        fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> Result<(), Error> {
            Err(E_NOTIMPL.into())
        }
        fn EnumFormatEtc(&self, _: u32) -> Result<IEnumFORMATETC, Error> {
            Err(E_NOTIMPL.into())
        }
        fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<IAdviseSink>) -> Result<u32, Error> {
            Err(E_NOTIMPL.into())
        }
        fn DUnadvise(&self, _: u32) -> Result<(), Error> {
            Err(E_NOTIMPL.into())
        }
        fn EnumDAdvise(&self) -> Result<IEnumSTATDATA, Error> {
            Err(E_NOTIMPL.into())
        }
    }

    #[test]
    fn takes_the_picture_a_browser_hands_over() {
        let d: IDataObject = Browser { with_content: true }.into();
        assert!(useful(&d));
        let got = read(&d);
        assert_eq!(got.len(), 1);
        // The content comes first, so nothing has to be downloaded.
        let (p, name) = open_best(&got[0]).unwrap();
        assert_eq!((p, name.as_str()), (sample(), "red panda"));
    }

    #[test]
    fn otherwise_the_address_of_the_picture_counts() {
        let got = read(&Browser { with_content: false }.into());
        let a: Vec<_> = got[0].iter().map(|o| if let Offer::Address(a) = o { a.as_str() } else { "?" }).collect();
        assert_eq!(a, ["https://a.org/pics/x.png", "https://a.org/article"]);
    }
}
