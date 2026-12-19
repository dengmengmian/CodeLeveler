// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! Adapted from cua-driver-core/src/capture_registry.rs, d7c182f4d8b3.
//! Each session retains only its latest window mapping. PNG ownership,
//! image processing and authorization stay with the calling host.

use crate::state::ObservationState;
use crate::{ActRequest, Bounds, CuaError, CuaResult, Point, Screenshot};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use thiserror::Error;
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub struct CaptureId {
    namespace: [u8; 16],
    sequence: u64,
}

impl fmt::Debug for CaptureId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("CaptureId(")?;
        fmt::Display::fmt(self, formatter)?;
        formatter.write_str(")")
    }
}

impl fmt::Display for CaptureId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("capture_")?;
        for byte in self.namespace {
            write!(formatter, "{byte:02x}")?;
        }
        write!(formatter, "_{:016x}", self.sequence)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EncodedScreenshotDimensions {
    width: u32,
    height: u32,
}

impl EncodedScreenshotDimensions {
    pub fn new(width: u32, height: u32) -> Result<Self, CaptureStoreError> {
        if width == 0 || height == 0 {
            return Err(CaptureStoreError::InvalidEncodedDimensions);
        }
        Ok(Self { width, height })
    }

    pub fn width(self) -> u32 {
        self.width
    }

    pub fn height(self) -> u32 {
        self.height
    }
}

/// Continuous affine mapping from screenshot pixels to action coordinates.
///
/// For a screenshot point `(x, y)`, the action point is:
/// `((m11*x) + (m12*y) + tx, (m21*x) + (m22*y) + ty)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenshotToActionTransform {
    m11: f64,
    m12: f64,
    m21: f64,
    m22: f64,
    tx: f64,
    ty: f64,
}

impl ScreenshotToActionTransform {
    pub fn new(
        m11: f64,
        m12: f64,
        m21: f64,
        m22: f64,
        tx: f64,
        ty: f64,
    ) -> Result<Self, CaptureStoreError> {
        let values = [m11, m12, m21, m22, tx, ty];
        let determinant = m11.mul_add(m22, -(m12 * m21));
        if values.iter().any(|value| !value.is_finite())
            || !determinant.is_finite()
            || determinant.abs() <= f64::EPSILON
        {
            return Err(CaptureStoreError::InvalidTransform);
        }
        Ok(Self {
            m11,
            m12,
            m21,
            m22,
            tx,
            ty,
        })
    }

    pub fn apply(self, x: f64, y: f64) -> (f64, f64) {
        (
            self.m11.mul_add(x, self.m12.mul_add(y, self.tx)),
            self.m21.mul_add(x, self.m22.mul_add(y, self.ty)),
        )
    }

    fn validate_extent(
        self,
        dimensions: EncodedScreenshotDimensions,
    ) -> Result<(), CaptureStoreError> {
        let max_x = f64::from(dimensions.width.saturating_sub(1));
        let max_y = f64::from(dimensions.height.saturating_sub(1));
        for (x, y) in [(0.0, 0.0), (max_x, 0.0), (0.0, max_y), (max_x, max_y)] {
            let (action_x, action_y) = self.apply(x, y);
            if !action_x.is_finite() || !action_y.is_finite() {
                return Err(CaptureStoreError::NonFiniteExtent);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Error, Eq, PartialEq)]
pub enum CaptureStoreError {
    #[error("encoded screenshot dimensions are invalid or do not match the PNG")]
    InvalidEncodedDimensions,
    #[error("screenshot-to-action transform is invalid")]
    InvalidTransform,
    #[error("screenshot-to-action transform is not finite across the encoded image extent")]
    NonFiniteExtent,
}

impl From<CaptureStoreError> for CuaError {
    fn from(error: CaptureStoreError) -> Self {
        Self::InvalidAction(error.to_string())
    }
}

#[derive(Debug)]
pub(crate) struct BoundCapture {
    id: String,
    window: u64,
    pid: u32,
    app: String,
    bounds: Bounds,
    expires_at: Instant,
    encoded: EncodedScreenshotDimensions,
    transform: ScreenshotToActionTransform,
    resized: bool,
}

fn stale() -> CuaError {
    CuaError::InvalidAction(
        "capture_id expired, replaced or unknown in this session; take a fresh window screenshot"
            .into(),
    )
}

impl BoundCapture {
    pub(crate) fn changed(&self, info: &crate::WindowInfo) -> bool {
        info.id == self.window
            && (info.pid != self.pid || info.app != self.app || info.bounds != self.bounds)
    }

    fn transform(
        bounds: Bounds,
        size: EncodedScreenshotDimensions,
    ) -> CuaResult<ScreenshotToActionTransform> {
        if bounds.width <= 0.0 || bounds.height <= 0.0 {
            return Err(CaptureStoreError::InvalidTransform.into());
        }
        let transform = ScreenshotToActionTransform::new(
            bounds.width / f64::from(size.width()),
            0.0,
            0.0,
            bounds.height / f64::from(size.height()),
            bounds.x,
            bounds.y,
        )?;
        transform.validate_extent(size)?;
        Ok(transform)
    }

    fn project(&self, window: u64, point: Point) -> CuaResult<Point> {
        if window != self.window {
            return Err(CuaError::InvalidAction(
                "capture_id belongs to a different window".into(),
            ));
        }
        let max_x = f64::from(self.encoded.width());
        let max_y = f64::from(self.encoded.height());
        if !point.x.is_finite()
            || !point.y.is_finite()
            || point.x < 0.0
            || point.y < 0.0
            || point.x >= max_x
            || point.y >= max_y
        {
            return Err(CuaError::InvalidAction(
                "pixel outside the delivered screenshot".into(),
            ));
        }
        let (x, y) = self.transform.apply(point.x, point.y);
        let screen = Point { x, y };
        self.bounds.require_point(screen)?;
        Ok(screen)
    }
}

impl ObservationState {
    pub(crate) fn publish_capture(&mut self, screenshot: &mut Screenshot) -> CuaResult<()> {
        self.capture = None;
        let Some(window) = &screenshot.window else {
            return Ok(());
        };
        let encoded = EncodedScreenshotDimensions::new(screenshot.width, screenshot.height)?;
        let transform = BoundCapture::transform(screenshot.bounds, encoded)?;
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = CaptureId {
            namespace: *Uuid::new_v4().as_bytes(),
            sequence: NEXT.fetch_add(1, Ordering::Relaxed),
        }
        .to_string();
        screenshot.capture_id = Some(id.clone());
        self.capture = Some(BoundCapture {
            id,
            window: window.id,
            pid: window.pid,
            app: window.app.clone(),
            bounds: screenshot.bounds,
            expires_at: Instant::now() + TTL,
            encoded,
            transform,
            resized: false,
        });
        Ok(())
    }

    fn current_capture(&self, id: &str) -> CuaResult<&BoundCapture> {
        let capture = self
            .capture
            .as_ref()
            .filter(|c| c.id == id && Instant::now() < c.expires_at)
            .ok_or_else(stale)?;
        let observed = self.observed_window(capture.window).ok_or_else(stale)?;
        if observed.pid != capture.pid
            || observed.app != capture.app
            || observed.bounds != capture.bounds
        {
            return Err(stale());
        }
        Ok(capture)
    }

    pub(crate) fn resize_capture(&mut self, id: &str, width: u32, height: u32) -> CuaResult<()> {
        let current = self.current_capture(id)?;
        if current.resized || width > current.encoded.width() || height > current.encoded.height() {
            return Err(CuaError::InvalidAction(
                "expected a single bounded screenshot resize".into(),
            ));
        }
        let encoded = EncodedScreenshotDimensions::new(width, height)?;
        let transform = BoundCapture::transform(current.bounds, encoded)?;
        let current = self.capture.as_mut().ok_or_else(stale)?;
        current.transform = transform;
        current.encoded = encoded;
        current.resized = true;
        Ok(())
    }

    // Project both endpoints under the session lock. The backend still
    // revalidates the live target before any input is issued.
    pub(crate) fn project_capture(&self, id: &str, request: &mut ActRequest) -> CuaResult<Instant> {
        let capture = self.current_capture(id)?;
        match request {
            ActRequest::Click {
                window: Some(window),
                reference: None,
                point: Some(point),
                ..
            } => {
                *point = capture.project(*window, *point)?;
            }
            ActRequest::Drag { window, start, end } => {
                (*start, *end) = (
                    capture.project(*window, *start)?,
                    capture.project(*window, *end)?,
                );
            }
            _ => {
                return Err(CuaError::InvalidAction(
                    "capture_id requires a window and click or drag pixels".into(),
                ));
            }
        }
        Ok(capture.expires_at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ActionKind, ComputerUse, MouseButton, RequestKind, WindowInfo};
    use std::sync::{Arc, atomic::AtomicBool};

    fn fixture() -> Screenshot {
        let bounds = Bounds {
            x: -800.5,
            y: -231.0,
            width: 720.0,
            height: 300.0,
        };
        Screenshot {
            bounds,
            capture_id: None,
            png: vec![],
            width: 1440,
            height: 600,
            scale: 2.0,
            target: "fixture".into(),
            window: Some(WindowInfo {
                id: 42,
                pid: 52,
                app: "fixture".into(),
                title: "fixture".into(),
                bounds,
                on_screen: true,
                focused: true,
            }),
        }
    }

    fn publish(state: &mut ObservationState) -> String {
        let mut shot = fixture();
        state.record_windows(std::slice::from_ref(shot.window.as_ref().unwrap()));
        state.publish_capture(&mut shot).unwrap();
        shot.capture_id.unwrap()
    }

    fn click(window: u64, x: f64, y: f64) -> ActRequest {
        ActRequest::Click {
            window: Some(window),
            reference: None,
            point: Some(Point { x, y }),
            button: MouseButton::Left,
            count: 1,
        }
    }

    #[test]
    fn resize_and_projection_are_scoped_bounded_and_single_use() {
        let computer = ComputerUse::new();
        let id = publish(computer.lock().state("a"));
        let other = publish(computer.lock().state("b"));
        assert_ne!(other, id);
        let act = |session, action| {
            computer.act_on_capture(
                session,
                &id,
                action,
                false,
                Arc::new(AtomicBool::new(false)),
            )
        };
        assert!(computer.resize_capture("b", &id, 600, 249).is_err());
        assert!(computer.resize_capture("a", &id, 0, 249).is_err());
        assert!(computer.resize_capture("a", &id, 1441, 249).is_err());
        computer.resize_capture("a", &id, 600, 249).unwrap();
        assert!(computer.resize_capture("a", &id, 500, 200).is_err());
        assert!(act("b", click(42, 1., 1.)).is_err());
        for request in [
            click(41, 1., 1.),
            click(42, -0.1, 1.),
            click(42, 600., 1.),
            click(42, 1., 249.),
            click(42, f64::INFINITY, 1.),
            click(42, f64::NAN, 1.),
            ActRequest::FocusWindow { window: 42 },
            ActRequest::Drag {
                window: 42,
                start: Point { x: 10., y: 20. },
                end: Point { x: 600., y: 50. },
            },
        ] {
            assert!(matches!(act("a", request), Err(CuaError::InvalidAction(_))));
        }
        assert!(computer.lock().tx.is_none());
        let (tx, rx) = std::sync::mpsc::channel();
        computer.lock().tx = Some(tx);
        let worker = std::thread::spawn(move || {
            let request = rx.recv_timeout(Duration::from_secs(3)).unwrap();
            let RequestKind::Act(resolved) = request.kind else {
                panic!("expected action")
            };
            let ActionKind::Drag {
                start, end, bounds, ..
            } = resolved.action
            else {
                panic!("expected drag")
            };
            assert_eq!(bounds, fixture().bounds);
            assert_eq!(
                start,
                Point {
                    x: -800.5,
                    y: -231.
                }
            );
            assert_eq!(end.x, -440.5);
            assert!((end.y + 81.0).abs() < 1e-12);
            request
                .reply
                .send(Err(CuaError::EffectUnknown(
                    "simulated interruption".into(),
                )))
                .unwrap();
        });
        let drag = ActRequest::Drag {
            window: 42,
            start: Point { x: 0., y: 0. },
            end: Point { x: 300., y: 124.5 },
        };
        assert!(matches!(
            act("a", drag.clone()),
            Err(CuaError::EffectUnknown(_))
        ));
        worker.join().unwrap();
        assert!(matches!(act("a", drag), Err(CuaError::InvalidAction(_))));
        assert!(computer.lock().state("b").current_capture(&other).is_ok());
    }

    #[test]
    fn replaced_expired_or_moved_capture_cannot_be_revived() {
        let mut state = ObservationState::default();
        let first = publish(&mut state);
        let second = publish(&mut state);
        let mut action = click(42, 720., 300.);
        assert!(state.project_capture(&first, &mut action).is_err());
        state.project_capture(&second, &mut action).unwrap();
        assert!(matches!(
            action,
            ActRequest::Click {
                point: Some(Point { x: -440.5, y: -81. }),
                ..
            }
        ));
        state.capture.as_mut().unwrap().expires_at = Instant::now();
        assert!(state.current_capture(&second).is_err());
        for change in ["pid", "app", "bounds"] {
            let id = publish(&mut state);
            let original = fixture().window.unwrap();
            let mut moved = original.clone();
            match change {
                "pid" => moved.pid += 1,
                "app" => moved.app.push('!'),
                _ => moved.bounds.y += 1.,
            }
            state.record_windows(&[moved]);
            state.record_windows(&[original]);
            assert!(state.current_capture(&id).is_err());
        }
        let id = publish(&mut state);
        let mut display = fixture();
        display.window = None;
        state.publish_capture(&mut display).unwrap();
        assert!(display.capture_id.is_none());
        assert!(state.current_capture(&id).is_err());
    }

    #[test]
    fn transform_rejects_singular_and_non_finite_axes() {
        assert!(ScreenshotToActionTransform::new(1., 1., 1., 1., 0., 0.).is_err());
        assert!(ScreenshotToActionTransform::new(1., 0., 0., 1., f64::NAN, 0.).is_err());
        let size = EncodedScreenshotDimensions::new(4, 4).unwrap();
        let overflows = ScreenshotToActionTransform::new(f64::MAX, 0., 0., 1., 0., 0.).unwrap();
        assert!(overflows.validate_extent(size).is_err());
    }
}
