// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

// Episode Soll-Ist-Vergleich Report Template (issue #571)
// Aggregated across all non-archived shooting days of the episode.
// Reads data from report.json via the restricted virtual filesystem
// (shape: AggregateSollIstReport).

#set page(paper: "a4", margin: 2cm)
#set text(font: "Noto Sans", size: 10pt, lang: "de")

#let data = json("report.json")

#align(center)[
  #text(size: 16pt, weight: "bold")[Soll-Ist-Vergleich · Episode]
  #v(0.3cm)
  #if data.is_final [
    #text(size: 10pt, weight: "bold", fill: green.darken(20%))[Finale Version]
  ] else [
    #text(size: 10pt, fill: gray)[Vorläufig]
  ]
  #v(0.2cm)
  #text(size: 10pt)[#(str(data.wrapped_shooting_days)) von #(str(data.total_shooting_days)) Drehtagen abgeschlossen]
  #v(0.5cm)
]

#let rows = data.rows

#if rows.len() == 0 [
  #align(center)[
    #text(style: "italic")[Keine Daten vorhanden]
  ]
] else [
  #table(
    columns: (auto, auto, auto, auto, auto, auto, auto, auto, auto, auto),
    align: (center, center, center, left, left, left, left, center, center, center),
    [*Drehtag*], [*Szenen-Nr*], [*Script-Tag*], [*Ort*], [*Soll*], [*Ist*], [*Verschoben*], [*Fehlend*], [*Übersprungen*], [*Nachgedreht*],
    // `cell(...)` (see `_helpers.typ`) is mandatory for every table cell:
    // raw JSON numbers abort compilation with `expected content, found
    // integer` (issue #764).
    ..rows.map(row => (
      cell(row.shooting_day_label),
      cell(row.scene_number),
      cell(row.script_day),
      cell(row.location),
      cell(row.planned_order),
      cell(row.actual_order),
      cell(if row.moved { "Ja" } else { "–" }),
      cell(if row.missing { "Ja" } else { "–" }),
      cell(if row.skipped { "Ja" } else { "–" }),
      cell(if row.reshot_candidate { "Ja" } else { "–" }),
    )).flatten()
  )
]
