# PDF to Word — Design System

Inspired by the Scale.com visual reference captured by Inspo (2026-05-04). Adapt the principles for a practical Windows desktop application; do not reproduce Scale's marketing page or assets.

## Product principles
- The primary task is converting PDFs, not exploring a dashboard.
- New Run always opens **Add Files** in **Local / Standalone** mode.
- LAN is an explicit, user-selected workflow, never an automatic destination.
- Show the current stage, selected inputs, output format, and actionable errors.
- Prefer useful density and clear hierarchy over decorative hero layouts.

## Color tokens
| Token | Hex | Usage |
|---|---|---|
| Background | #04040c | Main application canvas |
| Surface | #0c0e19 | Panels and cards |
| Raised | #141727 | Inputs and secondary controls |
| Support violet | #3f3fbf | Selected/active support states |
| Accent cyan | #a3dcec | Primary actions, focus and active stage |
| Muted | #929dae | Secondary labels and helper text |
| Border | #303a4e | Subtle dividers and outlines |
| Success | #79cdb8 | Completed states |

## Typography
Use system UI fonts for reliable offline Windows rendering. Aeonik is a visual reference, not a required dependency. Use a compact desktop scale: page title 28–34 px, section title 18–22 px, body 14–15 px, caption 11–12 px. Use weight and contrast rather than oversized marketing typography.

## Spacing and shape
- 4px base grid; common spacing 8, 12, 16, 24, 32px.
- Panel radius 8–12px; controls 6px; avoid excessive rounded pills.
- Main content should remain readable at typical 1280×720 and 1366×768 Windows windows.

## Navigation
1. Add Files
2. Conversion Method
3. Processing
4. Results

Settings and Job History remain secondary header actions. LAN Mode is an explicit header action and should not replace the default local flow.

## Interaction states
- Primary action: cyan accent with high-contrast text.
- Hover/selected: violet support fill with cyan focus stroke.
- Disabled: muted text and subdued surface.
- Error: clearly visible text with a next step; never hide dependency failures.
- Progress: stage + page/file-level detail; do not present a static percentage as meaningful progress.

## Accessibility and resilience
- Never rely on color alone to communicate status.
- Keep labels explicit and controls keyboard accessible.
- Do not require network access or remote fonts for the interface.
