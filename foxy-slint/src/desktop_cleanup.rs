//! Localized presentation of the shared ordinary cleanup result.
use foxy_core::domain::{cleanup::{CleanupHistory, CleanupNotice, CleanupPlan}, recovery::MovementMode};

pub(crate) fn history_key(history: CleanupHistory) -> &'static str {
    match history {
        CleanupHistory::Join => "cleanup-join",
        CleanupHistory::Restore => "cleanup-restore",
        CleanupHistory::Untangle => "cleanup-untangle",
        CleanupHistory::Duplicates => "cleanup-duplicates",
    }
}

pub(crate) fn status(plan: &CleanupPlan, en: bool) -> String {
    use CleanupNotice::*;
    let mut messages: Vec<String> = plan.notices.iter().map(|n| match (*n, en) {
        (Healthy, true) => "No problems detected".into(),
        (Healthy, false) => "Проблем не обнаружено".into(),
        (ChronologyRestored, true) => "Chronology restored".into(),
        (ChronologyRestored, false) => "Хронология восстановлена".into(),
        (ChronologyUnavailable, true) => "Chronology is inconsistent: safe restoration is unavailable".into(),
        (ChronologyUnavailable, false) => "Хронология нарушена: безопасное восстановление невозможно".into(),
        (Untangled, true) => "Geometry untangled; timestamps not repaired".into(),
        (Untangled, false) => "Геометрия распутана; время не восстановлено".into(),
        (Partial, true) => "Partial restoration: timestamps remain unreliable".into(),
        (Partial, false) => "Восстановление частичное: время остаётся недостоверным".into(),
        (Duplicates(count), true) => format!("Exact duplicates removed: {count}"),
        (Duplicates(count), false) => format!("Удалено полных дубликатов: {count}"),
        (AutoJoins(count), true) => format!("Links automatically restored: {count}."),
        (AutoJoins(count), false) => format!("Автоматически восстановлено связей: {count}."),
        (Transfers(count), true) => format!("Possible transfers to review: {count}. Alt+Delete — break links."),
        (Transfers(count), false) => format!("Перелётов для проверки: {count}. Alt+Delete — разорвать."),
        (ResidualReview(count), true) => format!("Suspect fixes: {count}. Run cleanup again after reviewing transfers."),
        (ResidualReview(count), false) => format!("Подозрительных точек: {count}. Повторите очистку после проверки перелётов."),
        (Suspects { count, extensive: true }, true) => format!("Extensive damage: {count} points selected. The remaining track is not verified."),
        (Suspects { count, extensive: true }, false) => format!("Массовые повреждения: выделено {count} точек. Достоверность трека не подтверждена."),
        (Suspects { count, extensive: false }, true) => format!("Suspect points: {count}. Selected for manual review."),
        (Suspects { count, extensive: false }, false) => format!("Найдено подозрительных точек: {count}. Выделены для ручной проверки."),
        (JoinReview(count), true) => format!("Gaps to review: {count}. Alt+Backspace — join."),
        (JoinReview(count), false) => format!("Разрывов для проверки: {count}. Alt+Backspace — соединить."),
        (JoinDeferred(count), true) => format!("Possible gaps: {count}. Run cleanup again after reviewing the current selection."),
        (JoinDeferred(count), false) => format!("Возможны разрывы: {count}. Повторите очистку после проверки текущего выделения."),
    }).collect();
    messages.push(if plan.uav { if en { "UAV" } else { "БПЛА" } } else {
        match (plan.mode, en) {
            (MovementMode::Vehicle, true) => "profile - vehicle",
            (MovementMode::Vehicle, false) => "профиль - автомобиль",
            (MovementMode::Foot, true) => "profile - foot",
            (MovementMode::Foot, false) => "профиль - пеший",
            (MovementMode::Unknown, true) => "profile - unknown",
            (MovementMode::Unknown, false) => "профиль - неизвестно",
        }
    }.into());
    messages.join(" · ")
}
