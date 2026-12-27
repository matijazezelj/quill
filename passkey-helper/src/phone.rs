//! Shows the QR code, waits for the phone, and asks it.

use std::future::Future;
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use pxp::error::PxpError;
use pxp::qr_code_device::{PxpQrCodeDevice, PxpTransports, QrCodeOperationHint};
use pxp::{PxpUpdate, TunnelHandle, UpdateSink};
use qrcode::{Color, EcLevel, QrCode};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::request::{Kind, Request};
use crate::{Event, Failure, ctap};

/// How long the phone gets to hear that it's over. quill waits a little longer.
const GOODBYE: Duration = Duration::from_secs(2);

struct Updates(mpsc::UnboundedSender<PxpUpdate>);

impl UpdateSink for Updates {
    fn send_update(&self, update: PxpUpdate) {
        let _ = self.0.send(update);
    }
}

/// Does `request` with whichever phone scans the code. Reports each step, the
/// last being `Done` or `Failed`, and returns once the phone is let go.
pub async fn run(
    request: &Request,
    limit: Duration,
    cancelled: impl Future<Output = ()>,
    mut report: impl FnMut(Event),
) {
    let mut tunnel = None;
    let result = tokio::select! {
        result = async {
            // The limit starts after this, which may wait for the user.
            #[cfg(target_os = "macos")]
            let _adapter = crate::bluetooth::ready().await?;
            timeout(limit, ask(request, &mut tunnel, &mut report))
                .await
                .unwrap_or(Err(Failure::TIMEOUT))
        } => result,
        () = cancelled => Err(Failure::CANCELLED),
    };
    report(match result {
        Ok(response) => Event::Done(response),
        Err(failure) => Event::Failed(failure),
    });
    // Without this the phone shows an error, even after a success.
    if let Some(mut tunnel) = tunnel {
        let _ = timeout(GOODBYE, tunnel.close()).await;
    }
}

async fn ask(
    request: &Request,
    tunnel: &mut Option<TunnelHandle>,
    report: &mut impl FnMut(Event),
) -> Result<Value, Failure> {
    let command = ctap::command(request)?;
    let hint = match request.kind {
        Kind::Create { .. } => QrCodeOperationHint::MakeCredential,
        Kind::Get { .. } => QrCodeOperationHint::GetAssertionRequest,
    };
    // Transient: the phone isn't remembered.
    let device = PxpQrCodeDevice::new_transient(hint, PxpTransports::CloudAssistedOnly)
        .map_err(|_| Failure::PHONE)?;
    let qr = qr(&request.rp_id, &device.qr_code.to_string())?;

    let (sender, mut updates) = mpsc::unbounded_channel();
    let tunnel = tunnel.insert(pxp::connect(device, Updates(sender)));
    report(qr);
    loop {
        match updates.recv().await {
            Some(PxpUpdate::ProximityCheck | PxpUpdate::Authenticating) => {}
            Some(PxpUpdate::Connecting) => report(Event::Connecting),
            Some(PxpUpdate::Connected) => break,
            Some(PxpUpdate::Error(e)) => return Err(failure(&e)),
            None => return Err(Failure::PHONE),
        }
    }
    tunnel
        .ctap_sender
        .send(command)
        .await
        .map_err(|_| Failure::PHONE)?;
    report(Event::Approve);
    match tunnel.ctap_receiver.recv().await {
        Some(frame) => ctap::answer(request, &frame),
        // The connection ended; its last update may say why.
        None => match updates.recv().await {
            Some(PxpUpdate::Error(e)) => Err(failure(&e)),
            _ => Err(Failure::PHONE),
        },
    }
}

fn failure(e: &PxpError) -> Failure {
    match e {
        PxpError::TransportUnavailable => Failure::BLUETOOTH,
        PxpError::WebSocket(_) | PxpError::Io(_) | PxpError::PxpTunnel(_) => Failure::NETWORK,
        PxpError::Timeout => Failure::TIMEOUT,
        _ => Failure::PHONE,
    }
}

fn qr(site: &str, payload: &str) -> Result<Event, Failure> {
    let code =
        QrCode::with_error_correction_level(payload, EcLevel::L).map_err(|_| Failure::PHONE)?;
    let mut bits = vec![0u8; code.width().pow(2).div_ceil(8)];
    for (i, color) in code.to_colors().into_iter().enumerate() {
        if color == Color::Dark {
            bits[i / 8] |= 0x80 >> (i % 8);
        }
    }
    Ok(Event::Qr {
        site: site.into(),
        size: code.width(),
        modules: BASE64_STANDARD.encode(bits),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_qr_code_reads_back() {
        let payload = format!("FIDO:/{}", "0123456789".repeat(17));
        let Ok(Event::Qr { size, modules, .. }) = qr("example.com", &payload) else {
            panic!("no code")
        };
        let bits = BASE64_STANDARD.decode(modules).unwrap();
        let (scale, border) = (4, 4);
        let side = (size + 2 * border) * scale;
        let mut image = rqrr::PreparedImage::prepare_from_greyscale(side, side, |x, y| {
            let at = |v: usize| (v / scale).checked_sub(border).filter(|v| *v < size);
            let dark = at(x).zip(at(y)).is_some_and(|(x, y)| {
                let i = y * size + x;
                bits[i / 8] & (0x80 >> (i % 8)) != 0
            });
            if dark { 0 } else { 255 }
        });
        assert_eq!(image.detect_grids()[0].decode().unwrap().1, payload);
    }
}
