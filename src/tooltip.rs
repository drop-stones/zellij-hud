use crate::action_types::ActionType;
use crate::keybinds::{get_actions_for_mode, group_common_keys};
use crate::State;
use zellij_hud::text::visible_len;
use zellij_hud::tooltip_layout::{FRAME_COLS, FRAME_ROWS};

impl State {
    /// Render vertical which-key style tooltip.
    /// The popup is sized to match the content — no leading/trailing blank rows needed.
    pub(crate) fn render_tooltip(&self, rows: usize, cols: usize) {
        let mode_info = match &self.mode_info {
            Some(m) => m,
            None => {
                for row in 0..rows {
                    goto_row(row);
                    print!("{}", " ".repeat(cols));
                }
                return;
            }
        };

        let ma = get_actions_for_mode(mode_info, self.mode);
        let c = &self.hud_config;
        let border = c.tooltip_border;

        // Guard: pane too small to render anything meaningful.
        let min_rows = if border { FRAME_ROWS + 1 } else { 1 };
        let min_cols = if border { FRAME_COLS + 1 } else { 1 };
        if rows < min_rows || cols < min_cols {
            for row in 0..rows {
                goto_row(row);
                print!("{}", " ".repeat(cols));
            }
            return;
        }
        // Every reset re-applies the tooltip background, so padding and the
        // gaps between colored segments keep it too (empty = terminal default).
        let bg = c.resolve_color_with_accent(&c.tooltip_bg, &c.palette, self.mode).bg();
        let reset = format!("\x1b[0m{bg}");

        let key_color  = c.resolve_color_with_accent(&c.tooltip_key_color,   &c.palette, self.mode).fg();
        let sep_color  = c.resolve_color_with_accent(&c.tooltip_separator_color, &c.palette, self.mode).fg();
        let desc_color = c.resolve_color_with_accent(&c.tooltip_description_color, &c.palette, self.mode).fg();
        let mode_color = c.resolve_color_with_accent(&c.tooltip_mode_color,   &c.palette, self.mode).fg();
        let bdr_color  = c.resolve_color_with_accent(&c.tooltip_border_color, &c.palette, self.mode).fg();
        let separator  = c.tooltip_separator.as_str();

        let inner_cols = if border { cols.saturating_sub(FRAME_COLS) } else { cols };
        let has_common = !ma.common.is_empty();
        let inner_main = rows.saturating_sub(if border { FRAME_ROWS } else { 0 })
                              .saturating_sub(if has_common { 1 } else { 0 });
        let key_width  = ma.actions.iter().map(|a| a.key.len()).max().unwrap_or(0);

        // Each row starts with an explicit cursor move instead of relying on
        // auto-wrap at the pane width: wrapped rows form one logical line that
        // zellij reflows when the popup is resized, showing the old content
        // garbled for a frame before the fresh render arrives.
        let mut line = 0;
        let mut next_row = || {
            goto_row(line);
            print!("{bg}");
            line += 1;
        };

        // ── Top border ────────────────────────────────────────────────────────
        if border {
            let title_template = &c.tooltip_title;
            let mode_name = format!("{:?}", self.mode).to_lowercase();
            let title = if title_template.is_empty() {
                String::new()
            } else {
                title_template.replace("{mode}", &mode_name)
            };
            let inner_w = cols.saturating_sub(2);
            let dash_fill = if title.is_empty() {
                "─".repeat(inner_w)
            } else {
                let tv = visible_len(&title);
                let needed = tv + 3;
                if needed >= inner_w {
                    "─".repeat(inner_w)
                } else {
                    format!("─ {} {}", title, "─".repeat(inner_w - needed))
                }
            };
            next_row();
            print!("{bdr_color}┌{dash_fill}┐{reset}");
        }

        // ── Content rows ──────────────────────────────────────────────────────
        let mut row = 0;
        for action in ma.actions.iter().take(inner_main) {
            let key_pad = key_width.saturating_sub(action.key.len());
            let icon = action.action_type.icon();
            let desc = &action.description;
            let d_color = if action.action_type.is_mode_switch() { &mode_color } else { &desc_color };
            let icon_color = match &action.action_type {
                ActionType::SwitchToMode(m) => {
                    c.resolve_color_with_accent("accent", &c.palette, *m).fg()
                }
                _ => action.action_type.icon_color(&c.icon_colors).fg(),
            };
            let content = format!(
                " {key_color}{key}{reset}{pad} {sep_color}{separator}{reset} {icon_color}{icon}{reset} {d_color}{desc}{reset}",
                key = action.key,
                pad = " ".repeat(key_pad),
            );
            let cv = visible_len(&content);
            let pad = inner_cols.saturating_sub(cv);
            next_row();
            if border {
                print!("{bdr_color}│{reset}{content}{}{bdr_color}│{reset}", " ".repeat(pad));
            } else {
                print!("{content}{}", " ".repeat(pad));
            }
            row += 1;
        }
        // Fill any remaining content rows (e.g. pane slightly larger than content)
        while row < inner_main {
            next_row();
            if border {
                print!("{bdr_color}│{reset}{}{bdr_color}│{reset}", " ".repeat(inner_cols));
            } else {
                print!("{}", " ".repeat(cols));
            }
            row += 1;
        }

        // ── Common (back/exit) keys ───────────────────────────────────────────
        if has_common {
            let content = group_common_keys(&ma.common)
                .iter()
                .map(|(icons, desc)| {
                    format!("{key_color}{}{reset} {sep_color}{desc}{reset}", icons.join(" "))
                })
                .collect::<Vec<_>>()
                .join("  ");
            let cv = visible_len(&content);
            let lpad = inner_cols.saturating_sub(cv) / 2;
            let rpad = inner_cols.saturating_sub(cv + lpad);
            next_row();
            if border {
                print!("{bdr_color}│{reset}{}{content}{}{bdr_color}│{reset}",
                    " ".repeat(lpad), " ".repeat(rpad));
            } else {
                print!("{}{content}{}", " ".repeat(lpad), " ".repeat(rpad));
            }
        }

        // ── Bottom border ─────────────────────────────────────────────────────
        if border {
            next_row();
            print!("{bdr_color}└{}┘{reset}", "─".repeat(cols.saturating_sub(2)));
        }
        print!("\x1b[0m");
    }
}

/// Move the cursor to the start of `row` (0-based) in the plugin's pane.
fn goto_row(row: usize) {
    print!("\x1b[{};1H", row + 1);
}
