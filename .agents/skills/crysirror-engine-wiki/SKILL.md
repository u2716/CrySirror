---
name: crysirror-engine-wiki
description: Create, update or review CrySirror player-facing engine pages in docs/wiki/engines, including engine detection, VNDB game titles and compatibility ratings.
---

# CrySirror Engine Wiki

List all engines together in the README and Wiki indexes without development
status labels. Rate compatibility by game edition on each engine page.

Use one English page per engine. Follow this exact order, legend and two-column
table, even if neighboring pages use an older layout. Replace the example content.

```markdown
# Yuka System

## Engine detection

CrySirror checks the `.ykc` archives for a `start.yks` script with a `YKS001` header and a `default.ini` file with a valid `WindowSize`.

## Game compatibility

🟢 Playable　 🟡 In-game　 ⚪ Unknown

| Game and edition | Status |
| --- | --- |
| [Strawberry Nauts](https://vndb.org/v7507) (Windows, 2011) | 🟢 Playable |

## References

[Yuka System guide](../../../crates/crysirror-yuka/README.md)
```

- Check the current launcher detector. Explain the identifying files, paths or
  signatures in one or two short sentences. Keep filenames literal.
- List every game known to use the engine, including untested releases. Map
  confirmed VNDB engine labels in `tools/update_vndb_wiki.py` and retain games
  documented by other sources. Keep different engine ports on their respective
  pages. Link ambiguous RPG Maker releases through the shared catalog.
- Use the VNDB English title, falling back to its romanized title. Link the
  title to `https://vndb.org/v<number>`. Put edition, platform and year outside
  the link. Use plain text if there is no reliable match. One row per edition.
- Use only **🟢 Playable** for normal play, **🟡 In-game** for a game that
  reaches gameplay with functional problems, and **⚪ Unknown** for unverified
  playability. Preserve the owner's Playable ratings for the local collection.
  A catalog entry, successful detection or compilation alone establishes no rating
  beyond Unknown. Never claim a playthrough from a rating.
- Keep only relevant links under References. Link large Unknown catalogs as
  separate paginated lists. Preserve existing VNDB data during migration.
- No other headings, columns, adapter metadata, feature lists, limitations,
  launch commands, test logs or implementation notes. Keep technical details
  in the linked adapter guide.

Run `python3 .agents/skills/crysirror-engine-wiki/scripts/check.py PATH...`
on the pages in scope. Check names, editions, ratings and detector facts against
their sources separately. For previews, check the temporary files only.
