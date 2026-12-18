---
id: INV.CLI.PROVIDER-IS-NOT-A-FLAG
check:
  - tests/provider_matrix.rs::no_command_accepts_a_provider_flag
---

# Провайдера нельзя выбрать флагом или полем вызова

Ни у одной команды нет публичного аргумента выбора исполнителя.
