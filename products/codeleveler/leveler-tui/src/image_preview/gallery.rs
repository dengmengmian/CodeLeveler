//! Image rows belong to the same projection as the call or folded receipt.
use super::*;
use crate::i18n::Locale;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use leveler_model::StoredImageRef;
use ratatui_image::ResizeEncodeRender;
use std::rc::Rc;

const HEIGHT: usize = 10;

#[derive(Debug, Clone)]
pub(crate) struct Strip {
    top: usize,
    images: Rc<[StoredImageRef]>,
    columns: usize,
}

pub(crate) fn append<'a>(
    state: &AppState,
    calls: impl Iterator<Item = &'a crate::transcript::ToolCallBlock>,
    width: usize,
    out: &mut Vec<Line<'static>>,
) -> Option<Strip> {
    let mut images = Vec::new();
    let mut failed = false;
    for result in calls.filter_map(|call| call.images.as_ref()) {
        match result {
            Ok(refs) => images.extend_from_slice(refs),
            Err(()) => failed = true,
        }
    }
    let zh = state.locale == Locale::Zh;
    if failed {
        out.push(Line::from(if zh {
            "  图片保存失败"
        } else {
            "  Image archive failed"
        }));
    }
    let n = images.len();
    if n == 0 {
        return None;
    }
    let columns = if state.tool_gallery.protocol.supports_images() {
        n.min(3).min(width / 18)
    } else {
        0
    };
    let top = out.len();
    out.extend(std::iter::repeat_n(
        Line::default(),
        if columns > 0 { HEIGHT } else { 0 },
    ));
    let mut label = if zh {
        format!("  {n} 张图片")
    } else if n == 1 {
        "  1 image".into()
    } else {
        format!("  {n} images")
    };
    if columns > 0 && n > columns {
        label.push_str(&format!(" · +{}", n - columns));
    } else if columns == 0
        && let (Some(w), Some(h)) = (images[0].width, images[0].height)
    {
        label.push_str(&format!(" · {w}×{h}"));
    }
    out.push(Line::styled(
        label,
        Style::default().fg(state.theme.text.secondary),
    ));
    (columns > 0).then(|| Strip {
        top,
        images: images.into(),
        columns,
    })
}

#[derive(Clone, Debug)]
struct Tile {
    rect: Rect,
    images: Rc<[StoredImageRef]>,
    index: usize,
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Key {
    hash: String,
    size: (u16, u16),
    font: (u16, u16),
    bg: [u8; 4],
}

pub(crate) struct Gallery {
    pub(crate) protocol: PreviewProtocol,
    tiles: Vec<Tile>,
    preview: Option<Tile>,
    pinned: bool,
    cache: Vec<(Key, Option<Placed>)>,
    // Only one decoder runs at a time. The next job is chosen from the next viewport.
    job: Option<(Key, std::thread::JoinHandle<Option<Placed>>)>,
    pub(super) cleanup: Vec<String>,
}
impl std::fmt::Debug for Gallery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gallery")
            .field("tiles", &self.tiles.len())
            .finish_non_exhaustive()
    }
}
impl Default for Gallery {
    fn default() -> Self {
        Self {
            protocol: current_protocol(),
            tiles: vec![],
            preview: None,
            pinned: false,
            cache: vec![],
            job: None,
            cleanup: vec![],
        }
    }
}

fn encode(dir: PathBuf, key: Key, kind: PreviewProtocol) -> Option<Placed> {
    // The event supplies the session reference. The store verifies the bytes and hash.
    let (_, bytes) = leveler_media::MediaStore::new(dir)
        .load_bytes(&key.hash)
        .ok()?;
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(leveler_media::MAX_DIMENSION);
    limits.max_image_height = Some(leveler_media::MAX_DIMENSION);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let (w, h) = key.size;
    let (fw, fh) = key.font;
    let width = u32::from(w) * u32::from(fw);
    let height = u32::from(h) * u32::from(fh);
    if u64::from(width) * u64::from(height) > leveler_media::MAX_PIXELS {
        return None;
    }
    let image = if image.width() > width || image.height() > height {
        image.thumbnail(width, height)
    } else {
        image
    };
    let mut picker = ratatui_image::picker::Picker::from_fontsize(key.font);
    picker.set_protocol_type(kind.picker_type()?);
    picker.set_background_color(key.bg);
    let mut protocol = picker.new_resize_protocol(image);
    let area = protocol.size_for(preview_resize(), Rect::new(0, 0, w, h));
    protocol.resize_encode(&preview_resize(), area);
    protocol.last_encoding_result()?.ok()?;
    Some(Placed {
        protocol,
        uploaded: false,
        kind,
        background: key.bg,
    })
}

impl Gallery {
    pub(crate) fn begin_frame(&mut self) {
        self.tiles.clear();
    }
    pub(crate) fn visible(
        &mut self,
        sources: &[crate::conversation::view::SourceSpan],
        scroll: usize,
        content: Rect,
    ) {
        self.tiles.clear();
        for strip in sources.iter().filter_map(|s| s.gallery.as_ref()) {
            let top = strip.top.max(scroll);
            let bottom = (strip.top + HEIGHT).min(scroll + content.height as usize);
            if bottom < top + 3 {
                continue;
            }
            let width = (content.width / strip.columns as u16).min(44);
            for index in 0..strip.columns {
                self.tiles.push(Tile {
                    rect: Rect::new(
                        content.x + width * index as u16,
                        content.y + (top - scroll) as u16,
                        width - 1,
                        (bottom - top) as u16,
                    ),
                    images: strip.images.clone(),
                    index,
                });
            }
        }
    }

    pub(crate) fn ready(&self) -> bool {
        self.job.as_ref().is_some_and(|(_, job)| job.is_finished())
    }

    pub(crate) fn finish(&mut self) {
        if let Some((key, job)) = self.job.take() {
            self.cache.push((key, job.join().unwrap_or_default()));
        }
    }

    fn prune(&mut self, visible: &[Key]) {
        self.cache.retain(|(key, placed)| {
            if visible.contains(key) {
                return true;
            }
            if let Some(delete) = placed.as_ref().and_then(kitty_delete) {
                self.cleanup.push(delete);
            }
            false
        });
    }
    pub(super) fn clear(&mut self) {
        self.tiles.clear();
        self.preview = None;
        self.pinned = false;
        self.prune(&[]);
        self.job = None;
    }
}

fn gallery_hidden(state: &AppState) -> bool {
    !preview_open(state) || (!state.tool_gallery.tiles.is_empty() && shown_image(state).is_some())
}

pub(super) fn paint(frame: &mut Frame, state: &mut AppState) {
    if gallery_hidden(state) || frame.area().is_empty() {
        state.tool_gallery.clear();
        return;
    }
    let area = conversation_area(frame.area(), state);
    let dir = state.media_dir();
    let copy = copy_of(state);
    let gallery = &mut state.tool_gallery;
    if gallery.ready() {
        gallery.finish();
    }
    if gallery.preview.as_ref().is_some_and(|preview| {
        !gallery.tiles.iter().any(|tile| {
            tile.images == preview.images && (gallery.pinned || tile.rect == preview.rect)
        })
    }) {
        gallery.preview = None;
        gallery.pinned = false;
    }
    let mut visible = Vec::new();
    if !gallery.tiles.is_empty() {
        let font = font_size();
        let bg = rgba(state.theme.surface.canvas);
        let mut zoom = gallery.preview.clone();
        if let (Some(tile), Some(area)) = (&mut zoom, area) {
            tile.rect = area;
        }
        // Keep thumbnails cached beneath the enlarged view, but never transmit
        // an image whose cells will be overwritten in the same frame.
        for (index, tile) in gallery.tiles.iter().chain(zoom.iter()).enumerate() {
            let image = &tile.images[tile.index];
            let enlarged = index == gallery.tiles.len();
            let mut border = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(state.theme.text.secondary));
            if enlarged {
                border = border.title(format!(
                    " {} {}/{}  ← →  Esc ",
                    copy.kind,
                    tile.index + 1,
                    tile.images.len()
                ));
            }
            let inner = border.inner(tile.rect);
            if inner.is_empty() {
                continue;
            }
            let (w, h) = fit_cells(
                image.width.unwrap_or_default(),
                image.height.unwrap_or_default(),
                inner.width,
                inner.height,
                f64::from(font.0) / f64::from(font.1),
            );
            let draw = Rect::new(
                inner.x + (inner.width - w) / 2,
                inner.y + (inner.height - h) / 2,
                w,
                h,
            );
            let key = Key {
                hash: image.sha256.clone(),
                size: (w, h),
                font,
                bg,
            };
            visible.push(key.clone());
            if !enlarged && zoom.is_some() {
                continue;
            }
            frame.render_widget(Clear, tile.rect);
            frame.render_widget(border, tile.rect);
            let label = match gallery.cache.iter_mut().find(|(k, _)| *k == key) {
                Some((_, Some(placed))) => {
                    placed.protocol.render(draw, frame.buffer_mut());
                    placed.uploaded = true;
                    None
                }
                Some((_, None)) => Some(copy.unavailable),
                None => {
                    if gallery.job.is_none()
                        && let Some(dir) = dir.clone()
                    {
                        let kind = gallery.protocol;
                        let request = key.clone();
                        match std::thread::Builder::new()
                            .name("tool-image".into())
                            .spawn(move || encode(dir, request, kind))
                        {
                            Ok(job) => gallery.job = Some((key.clone(), job)),
                            Err(_) => gallery.cache.push((key.clone(), None)),
                        }
                    }
                    Some(if gallery.job.is_some() {
                        copy.loading
                    } else {
                        copy.unavailable
                    })
                }
            };
            if let Some(label) = label {
                frame.render_widget(Paragraph::new(label).centered(), inner);
            }
        }
    }
    gallery.prune(&visible);
}

pub(crate) fn mouse(state: &mut AppState, event: MouseEvent) -> bool {
    if !preview_open(state) || event.modifiers.contains(KeyModifiers::SHIFT) {
        return false;
    }
    let gallery = &mut state.tool_gallery;
    match event.kind {
        MouseEventKind::Moved | MouseEventKind::Down(MouseButton::Left) => {
            let click = event.kind == MouseEventKind::Down(MouseButton::Left);
            if gallery.pinned {
                if click {
                    gallery.preview = None;
                    gallery.pinned = false;
                }
                return true;
            }
            gallery.preview = gallery
                .tiles
                .iter()
                .find(|t| t.rect.contains((event.column, event.row).into()))
                .cloned();
            gallery.pinned = click && gallery.preview.is_some();
            gallery.pinned
        }
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            gallery.preview = None;
            gallery.pinned = false;
            false
        }
        _ => gallery.pinned,
    }
}

pub(crate) fn key(state: &mut AppState, key: KeyEvent) -> bool {
    if !preview_open(state) || !key.modifiers.is_empty() {
        return false;
    }
    let gallery = &mut state.tool_gallery;
    let Some(tile) = gallery.preview.as_mut() else {
        return false;
    };
    match key.code {
        KeyCode::Esc => {
            gallery.preview = None;
            gallery.pinned = false;
        }
        KeyCode::Right if gallery.pinned => tile.index = (tile.index + 1) % tile.images.len(),
        KeyCode::Left if gallery.pinned => {
            tile.index = (tile.index + tile.images.len() - 1) % tile.images.len()
        }
        _ => {
            gallery.preview = None;
            gallery.pinned = false;
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupted_media_never_reaches_the_terminal() {
        let root = tempfile::tempdir().unwrap();
        let store = leveler_media::MediaStore::new(root.path());
        let original = store.import_rgba(1, 1, &[0, 0, 0, 255]).unwrap();
        let other = store.import_rgba(1, 1, &[255, 255, 255, 255]).unwrap();
        std::fs::copy(other.path, original.path).unwrap();
        let key = Key {
            hash: original.sha256,
            size: (12, 4),
            font: (10, 20),
            bg: [0; 4],
        };
        assert!(encode(root.path().into(), key, PreviewProtocol::Kitty).is_none());
    }
}
