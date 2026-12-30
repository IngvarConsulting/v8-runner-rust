/// Ответ команды `apply`.
pub mod apply;
/// Shared artifact models.
pub mod artifact;
/// Artifact build/export domain models.
pub mod artifacts;
/// Bootstrap domain models.
pub mod bootstrap;
/// Build domain models.
pub mod build;
/// Capability matrix: who executes which operation on which target.
pub mod capability;
/// Путь поиска изменений набора.
pub mod change_detection;
/// Ответ команд `cluster`.
pub mod cluster;
/// Config bootstrap domain models.
pub mod config_init;
/// Source-format conversion domain models.
pub mod convert;
/// Ответ команд `dbms`.
pub mod dbms;
/// Ответ команд `debug-server`.
pub mod debug_server;
/// Ответ и предмет сравнения команды `diff`.
pub mod diff;
/// Dump domain models.
pub mod dump;
/// Shared execution result models.
pub mod execution;
/// Extension-management domain models.
pub mod extensions;
/// Information-base configuration package and snapshot export domain models.
pub mod infobase_export;
/// Init domain models.
pub mod init;
/// Structured issue models.
pub mod issue;
/// Launch domain models.
pub mod launch;
/// Ответ команд `agent hold`, `release`, `stop` и `status`.
pub mod live_agent;
/// Artifact load/import domain models.
pub mod load;
/// Следующий шаг, который называет отказ.
pub mod next_step;
/// Canonical selectors for partial dumps.
pub mod partial_dump_selector;
/// Установленные платформы и выбор раннера у `platforms`.
pub mod platforms;
/// Словарь хода долгой команды: фазы шагов, строки агента, причина отмены.
pub mod progress;
/// Web publication domain models.
pub mod publish;
pub(crate) mod quality;
pub(crate) mod repository;
/// Ответ команды `reset`.
pub mod reset;
/// Shared runner models.
pub mod runner;
/// Чужие сеансы базы у применения конфигурации.
pub mod sessions;
pub(crate) mod source_history;
/// Source set domain models.
pub mod source_set;
/// Ответ команд `standalone`.
pub mod standalone;
/// Состояние пары «каталог ↔ база» у `status`.
pub mod status;
/// Syntax-check domain models.
pub mod syntax;
/// Test domain models.
pub mod test;
/// Tool download domain models.
pub mod tools_download;
/// Предупреждение ответа и его машинный код.
pub mod warning;
/// Ответ команд `web`.
pub mod web;
