//! Seriell konsol: port, baud, databitar, paritet, stoppbitar och flödeskontroll.

use crate::{ConnectParams, SessionCommand, SessionEvent, SessionIo};
use remotish_core::settings::{FlowControl, Parity, SerialSettings};
use std::io::{Read, Write};
use std::time::Duration;

/// Serieportar som finns på datorn.
pub fn available_ports() -> Vec<String> {
    serialport::available_ports().map(|v| v.into_iter().map(|p| p.port_name).collect()).unwrap_or_default()
}

/// Bygger en `serialport`-konfiguration. Ogiltiga värden ger fel i stället för tyst standardvärde.
pub fn builder(s: &SerialSettings) -> Result<serialport::SerialPortBuilder, String> {
    let data_bits = match s.data_bits {
        5 => serialport::DataBits::Five,
        6 => serialport::DataBits::Six,
        7 => serialport::DataBits::Seven,
        8 => serialport::DataBits::Eight,
        n => return Err(format!("Ogiltigt antal databitar: {n}")),
    };
    let stop_bits = match s.stop_bits {
        1 => serialport::StopBits::One,
        2 => serialport::StopBits::Two,
        n => return Err(format!("Ogiltigt antal stoppbitar: {n}")),
    };
    let parity = match s.parity {
        Parity::None => serialport::Parity::None,
        Parity::Odd => serialport::Parity::Odd,
        Parity::Even => serialport::Parity::Even,
        p => return Err(format!("Paritet {p:?} stöds inte av drivrutinen")),
    };
    let flow = match s.flow_control {
        FlowControl::None => serialport::FlowControl::None,
        FlowControl::Software => serialport::FlowControl::Software,
        FlowControl::Hardware => serialport::FlowControl::Hardware,
    };
    if s.baud_rate == 0 {
        return Err("Baudhastighet saknas".into());
    }
    if s.port.trim().is_empty() {
        return Err("Port saknas".into());
    }
    Ok(serialport::new(s.port.trim(), s.baud_rate)
        .data_bits(data_bits)
        .stop_bits(stop_bits)
        .parity(parity)
        .flow_control(flow)
        .timeout(Duration::from_millis(50)))
}

pub(crate) async fn run(params: ConnectParams, mut io: SessionIo) -> Result<(), String> {
    let s = params.settings.serial.clone();
    io.status(format!("Öppnar {} ({} baud)…", s.port, s.baud_rate));
    // Windows seriedrivrutin kan hålla porten en kort stund efter att den stängts (t.ex. vid
    // återanslutning). Försök igen i upp till en sekund när porten är upptagen.
    let mut attempt = 0;
    let mut port = loop {
        match builder(&s)?.open() {
            Ok(p) => break p,
            // serialport rapporterar "Access is denied" som NoDevice, samma som en port som saknas.
            // Försök därför igen bara om porten faktiskt finns.
            Err(e)
                if attempt < 20
                    && matches!(e.kind(), serialport::ErrorKind::NoDevice | serialport::ErrorKind::Io(std::io::ErrorKind::PermissionDenied))
                    && available_ports().iter().any(|p| p.eq_ignore_ascii_case(s.port.trim())) =>
            {
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            Err(e) => return Err(format!("Kunde inte öppna {}: {e}", s.port)),
        }
    };
    let mut reader = port.try_clone().map_err(|e| e.to_string())?;
    let events = io.events.clone();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_reader = stop.clone();

    // Serieporten är blockerande; läs i en egen tråd.
    let reader_thread = std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while !stop_reader.load(std::sync::atomic::Ordering::Relaxed) {
            match reader.read(&mut buf) {
                Ok(0) => {}
                Ok(n) => {
                    if events.send(SessionEvent::Data(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(())
    });
    let _ = io.events.send(SessionEvent::Connected);

    let result = loop {
        match io.commands.recv().await {
            Some(SessionCommand::Input(bytes)) => {
                if let Err(e) = port.write_all(&bytes) {
                    break Err(e.to_string());
                }
            }
            Some(SessionCommand::Resize { .. }) | Some(SessionCommand::Special(crate::SpecialCommand::Telnet(_))) => {}
            Some(SessionCommand::Special(crate::SpecialCommand::Break)) => {
                // Break-signal i 250 ms ("Send Break").
                if port.set_break().is_ok() {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                    let _ = port.clear_break();
                }
            }
            Some(SessionCommand::Close) | None => break Ok(()),
        }
        if reader_thread.is_finished() {
            break Err("Porten stängdes".into());
        }
    };
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    // Släpp porten helt innan sessionen rapporteras stängd, annars nekar Windows en direkt
    // återanslutning ("Access is denied") medan läsartråden fortfarande håller sitt handtag.
    drop(port);
    let _ = tokio::task::spawn_blocking(move || reader_thread.join()).await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_and_invalid_settings() {
        let s = SerialSettings { port: "COM3".into(), baud_rate: 115_200, data_bits: 7, parity: Parity::Even, stop_bits: 2, flow_control: FlowControl::Hardware };
        let dbg = format!("{:?}", builder(&s).unwrap());
        for expected in ["COM3", "115200", "Seven", "Even", "Two", "Hardware"] {
            assert!(dbg.contains(expected), "{expected} saknas i {dbg}");
        }
        assert!(builder(&SerialSettings { data_bits: 9, ..s.clone() }).is_err());
        assert!(builder(&SerialSettings { stop_bits: 3, ..s.clone() }).is_err());
        assert!(builder(&SerialSettings { baud_rate: 0, ..s.clone() }).is_err());
        assert!(builder(&SerialSettings { port: " ".into(), ..s }).is_err());
    }

    #[test]
    fn listing_ports_does_not_fail() {
        // Datorn behöver inga serieportar; anropet ska bara fungera.
        let _ = available_ports();
    }
}
