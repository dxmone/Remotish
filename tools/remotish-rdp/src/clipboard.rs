//! Urklipp över CLIPRDR (MS-RDPECLIP): text åt båda hållen.
//!
//! IronRDP anropar [`Backend`] mitt i behandlingen av en PDU, då kanalen inte kan nås. Backenden
//! lägger därför bara händelser i en kö som sessionsloopen tar hand om efteråt (se
//! `session::handle_clipboard`). Bara textformaten `CF_UNICODETEXT` och `CF_TEXT` hanteras; filer
//! och bilder erbjuds aldrig, så servern begär dem inte heller.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use ironrdp_cliprdr::backend::CliprdrBackend;
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest, FileContentsResponse,
    FormatDataRequest, FormatDataResponse, LockDataId, OwnedFormatDataResponse,
};

/// Något som hänt på urklippskanalen och som sessionsloopen ska svara på.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipEvent {
    /// Kanalen är initierad: klienten ska skicka sin formatlista (tom om inget lokalt urklipp).
    RequestFormatList,
    /// Fjärrsidan har kopierat något i dessa format.
    RemoteCopy(Vec<ClipboardFormatId>),
    /// Fjärrsidan klistrar in och vill ha vårt urklipp i formatet.
    DataRequest(ClipboardFormatId),
    /// Svar på vår begäran om fjärrsidans data (`None` = fel/inte längre tillgängligt).
    DataResponse(Option<Vec<u8>>),
}

/// Kö som backenden fyller och sessionsloopen tömmer.
#[derive(Debug, Clone, Default)]
pub struct ClipQueue(Arc<Mutex<VecDeque<ClipEvent>>>);

impl ClipQueue {
    fn push(&self, ev: ClipEvent) {
        if let Ok(mut q) = self.0.lock() {
            q.push_back(ev);
        }
    }

    pub fn drain(&self) -> Vec<ClipEvent> {
        self.0.lock().map(|mut q| q.drain(..).collect()).unwrap_or_default()
    }
}

#[derive(Debug)]
pub struct Backend {
    queue: ClipQueue,
    temp_dir: String,
}

impl Backend {
    pub fn new(queue: ClipQueue) -> Self {
        Self {
            queue,
            temp_dir: std::env::temp_dir().to_string_lossy().into_owned(),
        }
    }
}

ironrdp_core::impl_as_any!(Backend);

impl CliprdrBackend for Backend {
    fn temporary_directory(&self) -> &str {
        &self.temp_dir
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::USE_LONG_FORMAT_NAMES
    }

    fn on_ready(&mut self) {}

    fn on_request_format_list(&mut self) {
        self.queue.push(ClipEvent::RequestFormatList);
    }

    fn on_process_negotiated_capabilities(&mut self, _capabilities: ClipboardGeneralCapabilityFlags) {}

    fn on_remote_copy(&mut self, available_formats: &[ClipboardFormat]) {
        self.queue
            .push(ClipEvent::RemoteCopy(available_formats.iter().map(ClipboardFormat::id).collect()));
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        self.queue.push(ClipEvent::DataRequest(request.format));
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        let data = (!response.is_error()).then(|| response.data().to_vec());
        self.queue.push(ClipEvent::DataResponse(data));
    }

    fn on_file_contents_request(&mut self, _request: FileContentsRequest) {}

    fn on_file_contents_response(&mut self, _response: FileContentsResponse<'_>) {}

    fn on_lock(&mut self, _data_id: LockDataId) {}

    fn on_unlock(&mut self, _data_id: LockDataId) {}
}

/// Vilket textformat som ska begäras av fjärrsidan (Unicode före ANSI).
pub fn wanted_format(formats: &[ClipboardFormatId]) -> Option<ClipboardFormatId> {
    [ClipboardFormatId::CF_UNICODETEXT, ClipboardFormatId::CF_TEXT]
        .into_iter()
        .find(|f| formats.contains(f))
}

/// Formatlistan för ett lokalt urklipp (tom lista = inget att erbjuda).
pub fn local_formats(text: Option<&str>) -> Vec<ClipboardFormat> {
    match text {
        Some(t) if !t.is_empty() => vec![ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)],
        _ => Vec::new(),
    }
}

/// Svar på fjärrsidans begäran om vårt urklipp.
pub fn data_response(text: Option<&str>, format: ClipboardFormatId) -> OwnedFormatDataResponse {
    match text {
        Some(t) if format == ClipboardFormatId::CF_UNICODETEXT => FormatDataResponse::new_unicode_string(t),
        Some(t) if format == ClipboardFormatId::CF_TEXT => FormatDataResponse::new_string(t),
        _ => FormatDataResponse::new_error(),
    }
}

/// Avkodar text från fjärrsidan: UTF-16LE för `CF_UNICODETEXT`, annars en byte per tecken
/// (Latin-1). Allt efter första NUL ignoreras.
pub fn decode_text(format: ClipboardFormatId, data: &[u8]) -> String {
    if format == ClipboardFormatId::CF_UNICODETEXT {
        let units: Vec<u16> = data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .take_while(|u| *u != 0)
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        data.iter().take_while(|b| **b != 0).map(|b| char::from(*b)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_queues_events() {
        let q = ClipQueue::default();
        let mut b = Backend::new(q.clone());
        b.on_request_format_list();
        b.on_remote_copy(&[
            ClipboardFormat::new(ClipboardFormatId::new(49_000)),
            ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT),
        ]);
        b.on_format_data_request(FormatDataRequest {
            format: ClipboardFormatId::CF_UNICODETEXT,
        });
        b.on_format_data_response(FormatDataResponse::new_error());
        b.on_format_data_response(FormatDataResponse::new_data(vec![b'a', 0]));
        assert_eq!(
            q.drain(),
            vec![
                ClipEvent::RequestFormatList,
                ClipEvent::RemoteCopy(vec![ClipboardFormatId::new(49_000), ClipboardFormatId::CF_UNICODETEXT]),
                ClipEvent::DataRequest(ClipboardFormatId::CF_UNICODETEXT),
                ClipEvent::DataResponse(None),
                ClipEvent::DataResponse(Some(vec![b'a', 0])),
            ]
        );
        assert!(q.drain().is_empty());
    }

    #[test]
    fn text_roundtrip() {
        let text = "Hej åäö €\r\nrad två";
        let resp = data_response(Some(text), ClipboardFormatId::CF_UNICODETEXT);
        assert_eq!(decode_text(ClipboardFormatId::CF_UNICODETEXT, resp.data()), text);
        let ansi = data_response(Some("abc"), ClipboardFormatId::CF_TEXT);
        assert_eq!(decode_text(ClipboardFormatId::CF_TEXT, ansi.data()), "abc");
        assert_eq!(decode_text(ClipboardFormatId::CF_TEXT, &[0xe5, 0, b'x']), "å");
        assert!(data_response(None, ClipboardFormatId::CF_UNICODETEXT).is_error());
        assert!(data_response(Some("x"), ClipboardFormatId::new(2)).is_error());
    }

    #[test]
    fn format_choice() {
        let u = ClipboardFormatId::CF_UNICODETEXT;
        let a = ClipboardFormatId::CF_TEXT;
        assert_eq!(wanted_format(&[a, u]), Some(u));
        assert_eq!(wanted_format(&[a]), Some(a));
        assert_eq!(wanted_format(&[ClipboardFormatId::new(8)]), None);
        assert!(local_formats(None).is_empty());
        assert!(local_formats(Some("")).is_empty());
        assert_eq!(local_formats(Some("x")).len(), 1);
    }
}
