### Added

- **審查會收斂。** reviewer 為每項意見標示嚴重度，輕微意見不阻擋，審查失敗兩次後中等意見也不再阻擋，核准時一併列給主 agent，見[審查怎麼收斂](../docs/m7-blocked-resume.md#審查怎麼收斂)。

### Fixed

- 審查輪數上限 `adversarial_review_limit` 改為累計修復過程中的失敗次數。以前每次修復後就歸零，等於沒有上限。
