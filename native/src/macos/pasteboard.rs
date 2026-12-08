//! Small AppKit pasteboard helpers shared by the macOS clipboard implementation.
//!
//! `arboard` already covers text and images on macOS. These helpers fill the two gaps that the
//! Win32 code covers with `CF_HDROP`: reading a file URL that Finder published, and offering a
//! temporary file alongside a pasted picture.

use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{
    NSPasteboard, NSPasteboardTypeFileURL, NSPasteboardTypePNG, NSPasteboardTypeString,
    NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSData, NSString};
use std::path::{Path, PathBuf};

fn general() -> Retained<NSPasteboard> {
    NSPasteboard::generalPasteboard()
}

fn png_type() -> &'static NSString {
    unsafe { NSPasteboardTypePNG }
}

fn tiff_type() -> &'static NSString {
    unsafe { NSPasteboardTypeTIFF }
}

fn string_type() -> &'static NSString {
    unsafe { NSPasteboardTypeString }
}

fn file_url_type() -> &'static NSString {
    unsafe { NSPasteboardTypeFileURL }
}

/// Names of every type on the general pasteboard, for diagnostics and exclusions.
pub fn type_names() -> Vec<String> {
    autoreleasepool(|_| {
        let Some(types) = general().types() else {
            return Vec::new();
        };
        (0..types.count())
            .map(|i| types.objectAtIndex(i).to_string())
            .collect()
    })
}

pub fn has_image() -> bool {
    type_names().iter().any(|t| {
        matches!(
            t.as_str(),
            "public.png"
                | "public.tiff"
                | "public.jpeg"
                | "com.compuserve.gif"
                | "public.webp"
                | "com.microsoft.bmp"
        )
    })
}

/// Password managers mark secrets with these types so history tools skip them.
pub fn is_concealed() -> bool {
    type_names().iter().any(|t| {
        t.contains("ConcealedType")
            || t.contains("org.nspasteboard")
            || t.contains("agilebits")
            || t.contains("ExcludeClipboardContentFromMonitorProcessing")
            || t.contains("Clipboard Viewer Ignore")
            || t.contains("1password")
    })
}

/// UTF-8 byte length of the plain-text representation, without decoding it into a Rust String.
pub fn text_byte_len() -> usize {
    autoreleasepool(|_| {
        general()
            .stringForType(string_type())
            .map_or(0, |s| s.len())
    })
}

fn image_exceeds_limits_on(
    pb: &NSPasteboard,
    max_bytes: usize,
    exceeds_png_header: impl Fn(&[u8]) -> bool,
) -> bool {
    autoreleasepool(|_| {
        let Some(types) = pb.types() else {
            return false;
        };
        let mut has_png = false;
        let mut has_tiff = false;
        for i in 0..types.count() {
            let ty = types.objectAtIndex(i);
            if ty.isEqualToString(png_type()) {
                has_png = true;
            } else if ty.isEqualToString(tiff_type()) {
                has_tiff = true;
            }
        }
        if has_png && let Some(data) = pb.dataForType(png_type()) {
            let len = data.len();
            if len > max_bytes {
                return true;
            }
            if len >= 24 {
                // SAFETY: `data` is an immutable pasteboard snapshot and is never mutated here.
                let bytes = unsafe { data.as_bytes_unchecked() };
                if bytes.get(..24).is_some_and(&exceeds_png_header) {
                    return true;
                }
            }
            // A usable PNG is what we record. Do not touch `public.tiff`: asking for it makes
            // pasteboardd synthesize an uncompressed bitmap, often 10–40× the PNG, on every copy.
            return false;
        }
        if has_tiff
            && let Some(data) = pb.dataForType(tiff_type())
            && data.len() > max_bytes
        {
            return true;
        }
        false
    })
}

/// Checks encoded PNG/TIFF size limits (and PNG IHDR dimensions) directly on the `NSData` buffer
/// inside an autorelease pool, without copying multi-megabyte bitmaps into Rust `Vec<u8>`s.
pub fn image_exceeds_limits(max_bytes: usize, exceeds_png_header: impl Fn(&[u8]) -> bool) -> bool {
    autoreleasepool(|_| image_exceeds_limits_on(&general(), max_bytes, exceeds_png_header))
}

/// Raw PNG bytes, for the fallback path when `arboard` cannot decode a picture.
pub fn png_bytes() -> Option<Vec<u8>> {
    autoreleasepool(|_| {
        general()
            .dataForType(png_type())
            .map(|data| NSData::to_vec(&data))
    })
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn path_from_file_url(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    // "file:///Users/..." or "file://localhost/Users/..."; drop an optional host.
    let path_part = &rest[rest.find('/').unwrap_or(0)..];
    let bytes = path_part.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let (hi, lo) = (hex(bytes[i + 1])?, hex(bytes[i + 2])?);
            decoded.push(hi * 16 + lo);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    Some(PathBuf::from(
        String::from_utf8_lossy(&decoded).into_owned(),
    ))
}

/// File URLs published as `public.file-url`, one per pasteboard item.
pub fn file_url_paths() -> Vec<PathBuf> {
    autoreleasepool(|_| {
        let pb = general();
        let ty = file_url_type();
        let mut out = Vec::new();
        if let Some(items) = pb.pasteboardItems() {
            for i in 0..items.count() {
                let item = items.objectAtIndex(i);
                if let Some(url) = item.stringForType(ty)
                    && let Some(path) = path_from_file_url(&url.to_string())
                {
                    out.push(path);
                }
            }
        }
        if out.is_empty()
            && let Some(url) = pb.stringForType(ty)
            && let Some(path) = path_from_file_url(&url.to_string())
        {
            out.push(path);
        }
        out
    })
}

fn file_url_for_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut url = String::with_capacity(raw.len() + 8);
    url.push_str("file://");
    for byte in raw.as_bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(*byte, b'/' | b'-' | b'_' | b'.' | b'~' | b':' | b'+')
        {
            url.push(*byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

fn write_png_on(pb: &NSPasteboard, png: &[u8], file: Option<&Path>) -> bool {
    pb.clearContents();
    let data = NSData::with_bytes(png);
    if !pb.setData_forType(Some(&data), png_type()) {
        return false;
    }
    if let Some(path) = file {
        let url = NSString::from_str(&file_url_for_path(path));
        let _ = pb.setString_forType(&url, file_url_type());
    }
    true
}

/// Publishes PNG bytes on the general pasteboard. Apps that want TIFF can still ask pasteboardd
/// to convert, which keeps that uncompressed bitmap out of this process.
pub fn write_png(png: &[u8], file: Option<&Path>) -> bool {
    autoreleasepool(|_| write_png_on(&general(), png, file))
}

/// Adds a file URL next to the image data `arboard` just wrote, without clearing the pasteboard.
pub fn append_file_url(path: &Path) {
    autoreleasepool(|_| {
        let url = NSString::from_str(&file_url_for_path(path));
        general().setString_forType(&url, file_url_type());
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&height.to_be_bytes());
        png
    }

    fn phys_footprint_bytes() -> Option<u64> {
        let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::proc_pid_rusage(
                std::process::id() as i32,
                libc::RUSAGE_INFO_V4,
                (&mut info as *mut libc::rusage_info_v4).cast(),
            )
        };
        (rc == 0).then_some(info.ri_phys_footprint)
    }

    #[test]
    fn image_exceeds_limits_checks_png_headers_and_tiff_sizes() {
        autoreleasepool(|_| {
            let pb = NSPasteboard::pasteboardWithUniqueName();
            let exceeds = |bytes: &[u8]| {
                bytes.len() >= 24
                    && &bytes[..8] == b"\x89PNG\r\n\x1a\n"
                    && &bytes[12..16] == b"IHDR"
                    && {
                        let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap()) as u64;
                        let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap()) as u64;
                        w == 0 || h == 0 || w.saturating_mul(h) > 1_000_000
                    }
            };

            pb.clearContents();
            let small_png = NSData::with_bytes(&png_header(800, 600));
            assert!(pb.setData_forType(Some(&small_png), png_type()));
            assert!(!image_exceeds_limits_on(&pb, 1024, exceeds));

            pb.clearContents();
            let huge_dims = NSData::with_bytes(&png_header(4000, 4000));
            assert!(pb.setData_forType(Some(&huge_dims), png_type()));
            assert!(image_exceeds_limits_on(&pb, 1024, exceeds));

            pb.clearContents();
            let big_tiff = NSData::with_bytes(&vec![0x5Au8; 2048]);
            assert!(pb.setData_forType(Some(&big_tiff), tiff_type()));
            assert!(image_exceeds_limits_on(&pb, 1024, exceeds));
            assert!(!image_exceeds_limits_on(&pb, 4096, exceeds));

            // A normal PNG next to a promised TIFF must not be rejected or materialized.
            pb.clearContents();
            let png = NSData::with_bytes(&png_header(32, 32));
            let promised_tiff = NSData::with_bytes(&vec![0x5Au8; 64 * 1024]);
            assert!(pb.setData_forType(Some(&png), png_type()));
            assert!(pb.setData_forType(Some(&promised_tiff), tiff_type()));
            assert!(pb.dataForType(png_type()).is_some());
            assert!(pb.dataForType(tiff_type()).unwrap().len() > 1024);
            assert!(!image_exceeds_limits_on(&pb, 1024, exceeds));

            pb.clearContents();
            let roundtrip = png_header(8, 8);
            assert!(write_png_on(&pb, &roundtrip, None));
            assert_eq!(pb.dataForType(png_type()).unwrap().len(), roundtrip.len());
            pb.clearContents();
        });
    }

    #[test]
    fn background_thread_pasteboard_reads_drain_autorelease_pool() {
        let (done_tx, done_rx) = mpsc::channel();
        let (exit_tx, exit_rx) = mpsc::channel();

        // Keep the background thread alive while measuring footprint, mirroring `start_monitor`.
        let worker = std::thread::spawn(move || {
            let payload = vec![0xA5u8; 4 * 1024 * 1024];
            let pb = autoreleasepool(|_| {
                let pb = NSPasteboard::pasteboardWithUniqueName();
                pb.clearContents();
                let data = NSData::with_bytes(&payload);
                assert!(pb.setData_forType(Some(&data), tiff_type()));
                pb
            });
            drop(payload);

            // Warm up once before capturing the baseline footprint.
            assert!(!image_exceeds_limits_on(&pb, 16 * 1024 * 1024, |_| false));
            let before = phys_footprint_bytes().expect("proc_pid_rusage failed");

            // 40 × 4 MiB = 160 MiB cumulative; without an autorelease pool this retains ~160 MiB.
            for _ in 0..40 {
                assert!(!image_exceeds_limits_on(&pb, 16 * 1024 * 1024, |_| false));
            }
            let after = phys_footprint_bytes().expect("proc_pid_rusage failed");
            done_tx.send((before, after)).unwrap();
            let _ = exit_rx.recv();
            autoreleasepool(|_| {
                pb.clearContents();
            });
        });

        let (before, after) = done_rx.recv().unwrap();
        let _ = exit_tx.send(());
        worker.join().unwrap();

        let growth = after.saturating_sub(before);
        assert!(
            growth < 32 * 1024 * 1024,
            "expected autorelease pool to drain on background thread, but footprint grew by {} MiB",
            growth / (1024 * 1024)
        );
    }
}
