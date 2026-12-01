//! Omvandling mellan COM:s `VARIANT` och ett enkelt Rust-värde.

use std::mem::ManuallyDrop;

use windows::Win32::Foundation::{VARIANT_BOOL, VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::System::Com::{IDispatch, SAFEARRAY};
use windows::Win32::System::Ole::{
    SafeArrayCreateVector, SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetLBound,
    SafeArrayGetUBound, SafeArrayGetVartype, SafeArrayPutElement,
};
use windows::Win32::System::Variant::{
    VAR_CHANGE_FLAGS, VARENUM, VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_BYREF, VT_DISPATCH,
    VT_DATE, VT_EMPTY, VT_ERROR, VT_I1, VT_I2, VT_I4, VT_I8, VT_INT, VT_NULL, VT_R4, VT_R8, VT_UI1, VT_UI2,
    VT_UI4, VT_UI8, VT_UINT, VT_UNKNOWN, VT_VARIANT, VariantChangeType, VariantClear,
    VariantCopyInd,
};
use windows_core::{BSTR, Interface};

/// Ett argument eller returvärde i Rust-form.
#[derive(Clone, Debug, Default)]
pub(crate) enum Val {
    #[default]
    Empty,
    Null,
    Bool(bool),
    Int(i64),
    Num(f64),
    Str(String),
    Array(Vec<Val>),
    Obj(IDispatch),
    /// Bytefält (`VT_ARRAY | VT_UI1`), t.ex. VRALib:s IBinaryStream.
    Bytes(Vec<u8>),
    /// `VT_DATE`: dagar sedan 1899-12-30 (lokal tid).
    Date(f64),
}

impl Val {
    /// Strängvärde enligt VBScript:s regler (True/False, tal som text).
    pub fn to_text(&self) -> String {
        match self {
            Val::Empty | Val::Null | Val::Obj(_) => String::new(),
            Val::Bool(b) => if *b { "True" } else { "False" }.to_owned(),
            Val::Int(i) => i.to_string(),
            Val::Num(f) => f.to_string(),
            Val::Str(s) => s.clone(),
            Val::Array(a) => a.iter().map(Val::to_text).collect::<Vec<_>>().join(" "),
            Val::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
            Val::Date(d) => ole_to_unix(*d)
                .and_then(|t| {
                    use chrono::TimeZone;
                    chrono::Local.timestamp_opt(t as i64, 0).single()
                })
                .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string())
                .unwrap_or_default(),
        }
    }

    pub fn to_f64(&self) -> f64 {
        match self {
            Val::Bool(b) => {
                if *b {
                    -1.0
                } else {
                    0.0
                }
            }
            Val::Int(i) => *i as f64,
            Val::Num(f) | Val::Date(f) => *f,
            Val::Str(s) => s.trim().replace(',', ".").parse().unwrap_or(0.0),
            _ => 0.0,
        }
    }

    pub fn to_i64(&self) -> i64 {
        match self {
            Val::Int(i) => *i,
            other => other.to_f64().round() as i64,
        }
    }

    pub fn to_bool(&self) -> bool {
        match self {
            Val::Bool(b) => *b,
            Val::Str(s) => {
                let s = s.trim();
                s.eq_ignore_ascii_case("true") || s.parse::<f64>().is_ok_and(|f| f != 0.0)
            }
            other => other.to_f64() != 0.0,
        }
    }

    pub fn is_missing(&self) -> bool {
        matches!(self, Val::Empty)
    }
}

fn vt(v: &VARIANT) -> VARENUM {
    unsafe { v.Anonymous.Anonymous.vt }
}

/// Läser ett (eventuellt referensöverfört) `VARIANT`.
///
/// # Safety
/// `v` måste vara ett giltigt, initierat `VARIANT`.
pub(crate) unsafe fn from_variant(v: &VARIANT) -> Val {
    let t = vt(v);
    if t.0 & VT_BYREF.0 != 0 {
        unsafe {
            if t.0 & !VT_BYREF.0 == VT_VARIANT.0 {
                let inner = v.Anonymous.Anonymous.Anonymous.pvarVal;
                return if inner.is_null() { Val::Empty } else { from_variant(&*inner) };
            }
            let mut tmp = VARIANT::default();
            if VariantCopyInd(&mut tmp, v).is_err() {
                return Val::Empty;
            }
            let r = from_variant(&tmp);
            let _ = VariantClear(&mut tmp);
            return r;
        }
    }
    if t.0 & VT_ARRAY.0 != 0 {
        return unsafe { from_safearray(v.Anonymous.Anonymous.Anonymous.parray) };
    }
    unsafe {
        let u = &v.Anonymous.Anonymous.Anonymous;
        match t {
            // VT_ERROR = utelämnat valfritt argument.
            VT_EMPTY | VT_ERROR => Val::Empty,
            VT_NULL => Val::Null,
            VT_BOOL => Val::Bool(u.boolVal.0 != 0),
            VT_I1 => Val::Int(u.cVal as i64),
            VT_UI1 => Val::Int(u.bVal as i64),
            VT_I2 => Val::Int(u.iVal as i64),
            VT_UI2 => Val::Int(u.uiVal as i64),
            VT_I4 | VT_INT => Val::Int(u.lVal as i64),
            VT_UI4 | VT_UINT => Val::Int(u.ulVal as i64),
            VT_I8 => Val::Int(u.llVal),
            VT_UI8 => Val::Int(u.ullVal as i64),
            VT_R4 => Val::Num(u.fltVal as f64),
            VT_R8 => Val::Num(u.dblVal),
            VT_BSTR => Val::Str(u.bstrVal.to_string()),
            VT_DATE => Val::Date(u.date),
            VT_DISPATCH => match &*u.pdispVal {
                Some(d) => Val::Obj(d.clone()),
                None => Val::Null,
            },
            VT_UNKNOWN => match &*u.punkVal {
                Some(k) => k.cast::<IDispatch>().map(Val::Obj).unwrap_or(Val::Empty),
                None => Val::Null,
            },
            _ => {
                // Datum, valuta, decimal m.m.: låt OLE göra om till text.
                let mut tmp = VARIANT::default();
                if VariantChangeType(&mut tmp, v, VAR_CHANGE_FLAGS(0), VT_BSTR).is_ok() {
                    let r = from_variant(&tmp);
                    let _ = VariantClear(&mut tmp);
                    r
                } else {
                    Val::Empty
                }
            }
        }
    }
}

/// Läser en SAFEARRAY (flera dimensioner plattas ut).
unsafe fn from_safearray(psa: *mut SAFEARRAY) -> Val {
    if psa.is_null() {
        return Val::Array(Vec::new());
    }
    unsafe {
        // Flerdimensionella fält är ovanliga i skript; läs första dimensionen.
        let dims = SafeArrayGetDim(psa);
        if dims == 0 {
            return Val::Array(Vec::new());
        }
        let (Ok(lo), Ok(hi)) = (SafeArrayGetLBound(psa, 1), SafeArrayGetUBound(psa, 1)) else {
            return Val::Array(Vec::new());
        };
        let et = SafeArrayGetVartype(psa).unwrap_or(VT_VARIANT);
        if et == VT_UI1 {
            let mut bytes = Vec::new();
            for i in lo..=hi {
                let mut b = 0u8;
                let _ = SafeArrayGetElement(psa, &i, &mut b as *mut _ as *mut _);
                bytes.push(b);
            }
            return Val::Bytes(bytes);
        }
        let mut out = Vec::new();
        for i in lo..=hi {
            let mut idx = vec![0; dims as usize];
            idx[0] = i;
            let val = match et {
                VT_VARIANT => {
                    let mut e = VARIANT::default();
                    if SafeArrayGetElement(psa, idx.as_ptr(), &mut e as *mut _ as *mut _).is_ok() {
                        let r = from_variant(&e);
                        let _ = VariantClear(&mut e);
                        r
                    } else {
                        Val::Empty
                    }
                }
                VT_BSTR => {
                    let mut b = BSTR::new();
                    if SafeArrayGetElement(psa, idx.as_ptr(), &mut b as *mut _ as *mut _).is_ok() {
                        Val::Str(b.to_string())
                    } else {
                        Val::Empty
                    }
                }
                VT_I4 | VT_INT => {
                    let mut n = 0i32;
                    let _ = SafeArrayGetElement(psa, idx.as_ptr(), &mut n as *mut _ as *mut _);
                    Val::Int(n as i64)
                }
                _ => Val::Empty,
            };
            out.push(val);
        }
        Val::Array(out)
    }
}

/// Bygger ett `VARIANT` som anroparen äger (frigörs med `VariantClear`).
pub(crate) fn to_variant(v: Val) -> VARIANT {
    let mut var = VARIANT::default();
    unsafe {
        let inner = &mut *var.Anonymous.Anonymous;
        match v {
            Val::Empty => inner.vt = VT_EMPTY,
            // Strängvektorer (`Z:`-alternativ) blir en VBScript-array av VARIANT.
            Val::Array(items) => {
                let psa = SafeArrayCreateVector(VT_VARIANT, 0, items.len() as u32);
                if psa.is_null() {
                    inner.vt = VT_EMPTY;
                } else {
                    for (i, item) in items.into_iter().enumerate() {
                        let mut e = to_variant(item);
                        let idx = i as i32;
                        let _ = SafeArrayPutElement(psa, &idx, &e as *const VARIANT as *const _);
                        let _ = VariantClear(&mut e);
                    }
                    inner.vt = VARENUM(VT_ARRAY.0 | VT_VARIANT.0);
                    inner.Anonymous.parray = psa;
                }
            }
            Val::Null => inner.vt = VT_NULL,
            Val::Bool(b) => {
                inner.vt = VT_BOOL;
                inner.Anonymous.boolVal = bool_variant(b);
            }
            Val::Int(i) => {
                if let Ok(i) = i32::try_from(i) {
                    inner.vt = VT_I4;
                    inner.Anonymous.lVal = i;
                } else {
                    inner.vt = VT_R8;
                    inner.Anonymous.dblVal = i as f64;
                }
            }
            Val::Num(f) => {
                inner.vt = VT_R8;
                inner.Anonymous.dblVal = f;
            }
            Val::Str(s) => {
                inner.vt = VT_BSTR;
                inner.Anonymous.bstrVal = ManuallyDrop::new(BSTR::from(s));
            }
            Val::Obj(d) => {
                inner.vt = VT_DISPATCH;
                inner.Anonymous.pdispVal = ManuallyDrop::new(Some(d));
            }
            Val::Bytes(b) => {
                let psa = SafeArrayCreateVector(VT_UI1, 0, b.len() as u32);
                if psa.is_null() {
                    inner.vt = VT_EMPTY;
                } else {
                    for (i, byte) in b.iter().enumerate() {
                        let idx = i as i32;
                        let _ = SafeArrayPutElement(psa, &idx, byte as *const u8 as *const _);
                    }
                    inner.vt = VARENUM(VT_ARRAY.0 | VT_UI1.0);
                    inner.Anonymous.parray = psa;
                }
            }
            Val::Date(d) => {
                inner.vt = VT_DATE;
                inner.Anonymous.date = d;
            }
        }
    }
    var
}

/// OLE-datum (dagar sedan 1899-12-30, lokal tid) → sekunder sedan 1970.
pub(crate) fn ole_to_unix(d: f64) -> Option<f64> {
    use chrono::TimeZone;
    let base = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)?.and_hms_opt(0, 0, 0)?;
    let local = base + chrono::Duration::milliseconds((d * 86_400_000.0).round() as i64);
    chrono::Local.from_local_datetime(&local).earliest().map(|t| t.timestamp_millis() as f64 / 1000.0)
}

/// Sekunder sedan 1970 → OLE-datum i lokal tid.
pub(crate) fn unix_to_ole(t: f64) -> f64 {
    use chrono::TimeZone;
    let Some(local) = chrono::Local.timestamp_millis_opt((t * 1000.0) as i64).single() else { return 0.0 };
    let base = chrono::NaiveDate::from_ymd_opt(1899, 12, 30).and_then(|d| d.and_hms_opt(0, 0, 0)).unwrap_or_default();
    (local.naive_local() - base).num_milliseconds() as f64 / 86_400_000.0
}

fn bool_variant(b: bool) -> VARIANT_BOOL {
    if b { VARIANT_TRUE } else { VARIANT_FALSE }
}

/// Skriver ett returvärde till `out` (om anroparen vill ha ett).
///
/// # Safety
/// `out` måste vara null eller peka på ett initierat (tomt) `VARIANT`.
pub(crate) unsafe fn write_result(out: *mut VARIANT, v: Val) {
    if out.is_null() {
        return;
    }
    unsafe {
        let _ = VariantClear(out);
        *out = to_variant(v);
    }
}
