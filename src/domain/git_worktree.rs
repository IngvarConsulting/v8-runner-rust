//! Записи индекса Git для защиты файлов при выгрузке и сведения о пути поиска изменений.

use serde::{Deserialize, Serialize};

/// Запись индекса git под корнями наборов: файл нулевой ступени или ступень конфликта.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitIndexEntry {
    pub path: String,
    /// Вид из индекса: `100644`, `100755`, `120000` — ссылка, `160000` — подмодуль.
    pub mode: u32,
    /// Хеш blob в индексе.
    pub oid: String,
    /// `0` — обычная запись, `1..=3` — ступени незавершённого слияния.
    pub stage: u8,
}

/// Каким путём найдены изменения набора (`INV.USE-CASES.CHANGES-ARE-DETECTED-ON-DEMAND`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub enum DetectionPath {
    /// Проверенная версия проекта из локального канала.
    #[serde(rename = "project")]
    Project,
    /// Самостоятельное чтение исходников с диска.
    #[serde(rename = "scan")]
    Scan,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScanReason {
    /// Поставщик явно сообщил, что версия недоступна.
    ProjectUnavailable,
    /// Проверяется подготовленная копия EDT.
    EdtFormat,
}

/// Путь поиска изменений набора и, у чтения файлов, его причина.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct ChangeDetection {
    pub path: DetectionPath,
    /// Причина самостоятельного чтения, если применима.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ScanReason>,
}
