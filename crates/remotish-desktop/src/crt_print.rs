//! Utskrift av skärm eller markering (Arkiv → Skriv ut, `Screen.Print`, `crt.ActivePrinter`)
//! med Windows egen utskrift (GDI): texten skrivs med ett fast typsnitt på en eller flera sidor.
//!
//! Med en utdatafil (`DOCINFOW.lpszOutput`) skriver skrivardrivrutinen till filen i stället för
//! till skrivaren och visar ingen dialog – så testas utskriften med "Microsoft Print to PDF". I
//! helhetstesternas bakgrundsläge (`REMOTISH_BACKGROUND_WINDOW=1`) skrivs aldrig ut till en riktig
//! skrivare: bara till fil och bara med en virtuell skrivare (PDF/XPS).

use std::path::Path;

/// Skrivarna på datorn och systemets standardskrivare.
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Printers {
    pub printers: Vec<String>,
    pub default: Option<String>,
}

/// Delar upp text i sidor med högst `per_page` rader (minst en sida, även för tom text).
pub fn paginate(text: &str, per_page: usize) -> Vec<Vec<String>> {
    let per_page = per_page.max(1);
    let lines: Vec<String> = text.replace("\r\n", "\n").split('\n').map(|l| l.trim_end().to_string()).collect();
    // Tomma rader i slutet (skärmens nedre del) skrivs inte ut.
    let end = lines.iter().rposition(|l| !l.is_empty()).map_or(0, |i| i + 1);
    let lines = &lines[..end];
    if lines.is_empty() {
        return vec![Vec::new()];
    }
    lines.chunks(per_page).map(|c| c.to_vec()).collect()
}

/// En virtuell skrivare som bara skriver till fil (säker att använda i tester).
pub fn is_virtual_printer(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("print to pdf") || n.contains("xps document writer") || n.contains("onenote")
}

#[cfg(windows)]
mod imp {
    use super::{Printers, paginate};
    use std::path::Path;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateDCW, CreateFontW, DEFAULT_CHARSET, DeleteDC, DeleteObject, FIXED_PITCH, FW_NORMAL, GetDeviceCaps, GetTextMetricsW, HORZRES, LOGPIXELSY, SelectObject, TEXTMETRICW, TextOutW, VERTRES,
    };
    use windows_sys::Win32::Graphics::Printing::{EnumPrintersW, GetDefaultPrinterW, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL, PRINTER_INFO_4W};
    use windows_sys::Win32::Storage::Xps::{AbortDoc, DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// # Safety
    /// `p` måste vara en giltig NUL-avslutad UTF-16-sträng eller null.
    unsafe fn from_wide(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut n = 0;
        // SAFETY: strängen är NUL-avslutad enligt anroparen.
        while unsafe { *p.add(n) } != 0 {
            n += 1;
        }
        // SAFETY: n tecken före NUL är läsbara.
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) })
    }

    pub fn printers() -> Printers {
        let mut out = Printers::default();
        let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
        let (mut needed, mut count) = (0u32, 0u32);
        // SAFETY: första anropet frågar bara efter buffertstorleken.
        unsafe { EnumPrintersW(flags, std::ptr::null(), 4, std::ptr::null_mut(), 0, &mut needed, &mut count) };
        if needed > 0 {
            let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
            // SAFETY: bufferten har `needed` byte (8-justerad för PRINTER_INFO_4W).
            let ok = unsafe { EnumPrintersW(flags, std::ptr::null(), 4, buf.as_mut_ptr().cast(), needed, &mut needed, &mut count) };
            if ok != 0 {
                let infos = buf.as_ptr().cast::<PRINTER_INFO_4W>();
                for i in 0..count as usize {
                    // SAFETY: EnumPrintersW skrev `count` poster i bufferten.
                    let name = unsafe { from_wide((*infos.add(i)).pPrinterName) };
                    if !name.is_empty() {
                        out.printers.push(name);
                    }
                }
            }
        }
        let mut len = 0u32;
        // SAFETY: första anropet frågar efter längden.
        unsafe { GetDefaultPrinterW(std::ptr::null_mut(), &mut len) };
        if len > 0 {
            let mut buf = vec![0u16; len as usize];
            // SAFETY: bufferten har plats för `len` tecken.
            if unsafe { GetDefaultPrinterW(buf.as_mut_ptr(), &mut len) } != 0 {
                // SAFETY: GetDefaultPrinterW skriver en NUL-avslutad sträng.
                out.default = Some(unsafe { from_wide(buf.as_ptr()) }).filter(|s| !s.is_empty());
            }
        }
        out
    }

    /// Skriver ut texten på skrivaren. Returnerar antalet sidor.
    pub fn print_text(printer: &str, title: &str, text: &str, output: Option<&Path>) -> Result<usize, String> {
        let driver = wide("WINSPOOL");
        let device = wide(printer);
        // SAFETY: strängarna lever under anropet; ingen DEVMODE (skrivarens standard).
        let hdc = unsafe { CreateDCW(driver.as_ptr(), device.as_ptr(), std::ptr::null(), std::ptr::null()) };
        if hdc.is_null() {
            return Err(format!("Skrivaren {printer} kunde inte öppnas"));
        }
        struct Dc(windows_sys::Win32::Graphics::Gdi::HDC);
        impl Drop for Dc {
            fn drop(&mut self) {
                // SAFETY: handtaget skapades av CreateDCW och släpps en gång.
                unsafe { DeleteDC(self.0) };
            }
        }
        let dc = Dc(hdc);
        // SAFETY: giltigt enhetshandtag.
        let (dpi_y, width, height) = unsafe { (GetDeviceCaps(dc.0, LOGPIXELSY as i32), GetDeviceCaps(dc.0, HORZRES as i32), GetDeviceCaps(dc.0, VERTRES as i32)) };
        // 10 punkter Consolas, 2 cm marginal.
        let font_h = -(10 * dpi_y.max(72) / 72);
        let face = wide("Consolas");
        // SAFETY: typsnittsnamnet lever under anropet.
        let font = unsafe { CreateFontW(font_h, 0, 0, 0, FW_NORMAL as i32, 0, 0, 0, u32::from(DEFAULT_CHARSET), 0, 0, 0, u32::from(FIXED_PITCH), face.as_ptr()) };
        // SAFETY: typsnittet väljs in i enheten och återställs/släpps nedan.
        let old = unsafe { SelectObject(dc.0, font) };
        let mut tm: TEXTMETRICW = unsafe { std::mem::zeroed() };
        // SAFETY: tm är en giltig utdatapost.
        unsafe { GetTextMetricsW(dc.0, &mut tm) };
        let line_h = (tm.tmHeight + tm.tmExternalLeading).max(1);
        let margin = dpi_y * 2 / 3;
        let per_page = ((height - 2 * margin) / line_h).max(1) as usize;
        let _ = width;
        let pages = paginate(text, per_page);

        let name = wide(title);
        let out = output.map(|p| wide(&p.display().to_string()));
        let info = DOCINFOW {
            cbSize: std::mem::size_of::<DOCINFOW>() as i32,
            lpszDocName: name.as_ptr(),
            lpszOutput: out.as_ref().map_or(std::ptr::null(), |o| o.as_ptr()),
            lpszDatatype: std::ptr::null(),
            fwType: 0,
        };
        let result = (|| {
            // SAFETY: info och dess strängar lever under utskriften.
            if unsafe { StartDocW(dc.0, &info) } <= 0 {
                return Err(format!("Utskriften kunde inte startas på {printer}"));
            }
            for page in &pages {
                // SAFETY: giltigt handtag i ett pågående dokument.
                if unsafe { StartPage(dc.0) } <= 0 {
                    // SAFETY: avbryter det pågående dokumentet.
                    unsafe { AbortDoc(dc.0) };
                    return Err("Sidan kunde inte startas".into());
                }
                for (i, line) in page.iter().enumerate() {
                    let w: Vec<u16> = line.encode_utf16().collect();
                    if !w.is_empty() {
                        // SAFETY: w lever under anropet.
                        unsafe { TextOutW(dc.0, margin, margin + i as i32 * line_h, w.as_ptr(), w.len() as i32) };
                    }
                }
                // SAFETY: avslutar sidan som startades ovan.
                unsafe { EndPage(dc.0) };
            }
            // SAFETY: avslutar dokumentet.
            if unsafe { EndDoc(dc.0) } <= 0 {
                return Err("Utskriften kunde inte avslutas".into());
            }
            Ok(pages.len())
        })();
        // SAFETY: återställer det tidigare typsnittet och släpper vårt.
        unsafe {
            SelectObject(dc.0, old);
            DeleteObject(font);
        }
        result
    }
}

/// Skrivarna på datorn.
pub fn printers() -> Printers {
    #[cfg(windows)]
    {
        imp::printers()
    }
    #[cfg(not(windows))]
    {
        Printers::default()
    }
}

/// Skriver ut text. I bakgrundsläget (helhetstester) krävs en utdatafil och en virtuell skrivare.
pub fn print_text(printer: &str, title: &str, text: &str, output: Option<&Path>) -> Result<usize, String> {
    if printer.trim().is_empty() {
        return Err("Ingen skrivare vald".into());
    }
    if crate::background_window() && (output.is_none() || !is_virtual_printer(printer)) {
        return Err("I testläget skrivs bara ut till fil med en virtuell skrivare (t.ex. Microsoft Print to PDF)".into());
    }
    if let Some(dir) = output.and_then(Path::parent).filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("Kunde inte skapa {}: {e}", dir.display()))?;
    }
    #[cfg(windows)]
    {
        imp::print_text(printer, title, text, output)
    }
    #[cfg(not(windows))]
    {
        let _ = (title, text);
        Err("Utskrift stöds bara i Windows".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_skip_trailing_blank_lines() {
        let p = paginate("a\r\nb\nc  \n\n\n", 2);
        assert_eq!(p, vec![vec!["a".to_string(), "b".to_string()], vec!["c".to_string()]]);
        assert_eq!(paginate("", 10), vec![Vec::<String>::new()]);
        assert!(is_virtual_printer("Microsoft Print to PDF"));
        assert!(!is_virtual_printer("Canon PRO-10S series"));
    }
}
