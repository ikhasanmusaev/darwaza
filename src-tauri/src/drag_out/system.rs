//! Само системное перетаскивание (#124): готовые копии отдаются тому, куда
//! человек их бросит. Действие только «копировать» — получатель не может
//! забрать копию перемещением.
//!
//! Вызывать только из главного потока.

use tauri::WebviewWindow;

/// Чем кончилось: `true` — бросили и приняли, `false` — отменили.
pub type Done = Box<dyn Fn(bool) + Send + 'static>;

/// Linux (Wayland и X11) — свой код на GTK. Библиотека `drag` здесь не годится:
/// адреса она собирает без кодирования (`#`, `%` и пробел в имени ломают их) и
/// отключает отдачу данных на `drop-performed`, когда получатель их, возможно,
/// ещё не запросил.
#[cfg(target_os = "linux")]
pub fn start(
    window: &WebviewWindow,
    files: Vec<std::path::PathBuf>,
    done: Done,
) -> Result<(), &'static str> {
    use crate::errors::codes;
    use gtk::gdk;
    use gtk::glib::{self, SignalHandlerId};
    use gtk::prelude::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    thread_local! {
        // Обработчики прошлого перетаскивания: если `drag-end` не пришёл, они
        // снимаются перед следующим, а не копятся.
        static HANDLERS: RefCell<Vec<SignalHandlerId>> = const { RefCell::new(Vec::new()) };
    }
    fn forget(window: &gtk::ApplicationWindow) {
        for id in HANDLERS.with(|h| h.take()) {
            window.disconnect(id);
        }
    }

    let uris = files
        .iter()
        .map(|f| glib::filename_to_uri(f, None))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| {
            tracing::warn!(target: "drag", "адрес файла: {e}");
            codes::DRAG_START_FAILED
        })?;
    let window = window.gtk_window().map_err(|e| {
        tracing::warn!(target: "drag", "нет окна GTK: {e}");
        codes::DRAG_START_FAILED
    })?;

    // Пока команда шла из интерфейса, кнопку могли отпустить. Начатое без неё
    // перетаскивание прилипло бы к курсору и бросилось по следующему щелчку.
    let pointer = window
        .display()
        .default_seat()
        .and_then(|seat| seat.pointer());
    if let (Some(surface), Some(pointer)) = (window.window(), pointer) {
        let (_, _, _, mask) = surface.device_position(&pointer);
        if !mask.contains(gdk::ModifierType::BUTTON1_MASK) {
            tracing::debug!(target: "drag", "кнопка уже отпущена: {mask:?}");
            return Err(codes::DRAG_RELEASED);
        }
    }

    forget(&window);
    let data_get = window.connect_drag_data_get(move |_, _, data, _, _| {
        let list: Vec<&str> = uris.iter().map(|u| u.as_str()).collect();
        data.set_uris(&list);
    });
    let failed = Rc::new(Cell::new(false));
    let drag_failed = {
        let failed = failed.clone();
        window.connect_drag_failed(move |_, _, reason| {
            tracing::debug!(target: "drag", "не принято: {reason:?}");
            failed.set(true);
            glib::Propagation::Proceed
        })
    };
    let drag_end = window.connect_drag_end(move |window, _| {
        forget(window);
        done(!failed.get());
    });
    HANDLERS.with(|h| h.borrow_mut().extend([data_get, drag_failed, drag_end]));

    let targets = gtk::TargetList::new(&[]);
    targets.add_uri_targets(0);
    match window.drag_begin_with_coordinates(&targets, gdk::DragAction::COPY, 1, None, -1, -1) {
        Some(context) => {
            context.drag_set_icon_name("text-x-generic", 0, 0);
            Ok(())
        }
        None => {
            forget(&window);
            tracing::warn!(target: "drag", "GTK не начал перетаскивание");
            Err(codes::DRAG_START_FAILED)
        }
    }
}

/// Windows и macOS — библиотека `drag`. На Windows вызов не возвращается, пока
/// перетаскивание не кончится.
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub fn start(
    window: &WebviewWindow,
    files: Vec<std::path::PathBuf>,
    done: Done,
) -> Result<(), &'static str> {
    drag::start_drag(
        window,
        drag::DragItem::Files(files),
        drag::Image::Raw(include_bytes!("../../icons/32x32.png").to_vec()),
        move |result, _| done(matches!(result, drag::DragResult::Dropped)),
        drag::Options::default(),
    )
    .map_err(|e| {
        tracing::warn!(target: "drag", "перетаскивание не началось: {e}");
        crate::errors::codes::DRAG_START_FAILED
    })
}
