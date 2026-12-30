---
name: crysirror-reverse-engineering
description: Use when implementing, extending or auditing a CrySirror engine, VM or plugin, or tracing original behavior, ABI, opcodes and formats.
---

# Original-engine implementation and analysis

## Implementation coverage

- For every implementation, cover the full target version even when the
  available games never use some operations. Inventory the original dispatch
  tables and exposed APIs, including subcommands, argument variants, overloads,
  properties and events.
- Implement every valid operation and its observable effects. Registration,
  parsing, stubs and placeholder return values do not count. Preserve a no-op
  only when the original has that behavior.
- Check the implementation against the inventory. Exercise paths absent from
  game samples with synthetic behavior tests. A playable game alone cannot
  establish completeness.
- If a behavior cannot be established, identify the exact unresolved items
  and continue with the rest. Report missing evidence and untested behavior
  separately. Never claim full coverage with an incomplete inventory.

## Original-engine analysis

- Check the matching build's dispatch and helper code. Distinguish observed
  behavior, intentional no-ops, inference and unknowns.
- Keep [native mappings](../../../docs/native-api/README.md) beside the source.
  Record the profile, receiver, opcode, subselector, operand widths and PC units.
- Keep originals read-only and analysis databases outside the game folder.
  Keep game data, private paths, keys and dumps private.
