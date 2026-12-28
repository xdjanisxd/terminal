//! Shape bounded operator runs while leaving terminal cells and hit testing intact.
use crate::{RenderCell, RenderText};

fn operator(c: &RenderCell) -> bool {
    c.width == 1
        && !c.concealed
        && c.text.as_str().len() == 1
        && "=<>!-+*/|&:^~#.\\?%$@".contains(c.character)
}

fn compatible(a: &RenderCell, b: &RenderCell) -> bool {
    a.row == b.row
        && a.column + a.width == b.column
        && a.width < 8
        && a.foreground == b.foreground
        && a.background == b.background
        && a.bold == b.bold
        && a.italic == b.italic
        && a.underline == b.underline
        && a.underline_color == b.underline_color
        && a.strikethrough == b.strikethrough
}

pub(super) fn group(cells: &mut Vec<RenderCell>) {
    cells.dedup_by(|next, first| {
        if !operator(next) || !compatible(first, next) || (first.width == 1 && !operator(first)) {
            return false;
        }
        if first.width > 1 && !first.text.as_str().is_ascii() {
            return false;
        }
        if first.width == 1 {
            first.text = RenderText::Combined(String::from(first.character));
        }
        let RenderText::Combined(text) = &mut first.text else {
            return false;
        };
        text.push(next.character);
        first.width += 1;
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TerminalRenderData;
    use terminal_core::{TerminalDimensions, TerminalParser, TerminalState};

    #[test]
    fn keycap_grapheme_does_not_join_adjacent_operators() {
        let mut state = TerminalState::new(TerminalDimensions::new(8, 2).unwrap());
        TerminalParser::new()
            .advance(&mut state, "#️⃣=>".as_bytes())
            .unwrap();
        let mut data = TerminalRenderData::from_terminal(&state);
        group(&mut data.cells);
        assert_eq!(data.cells[0].text.as_str(), "#️⃣");
        assert_eq!(data.cells[1].text.as_str(), "=>");
    }

    #[test]
    fn operators_respect_gaps_styles_and_rows() {
        let mut state = TerminalState::new(TerminalDimensions::new(16, 3).unwrap());
        TerminalParser::new()
            .advance(&mut state, b"!== -> =\x1b[31m>\r\n<= real")
            .unwrap();
        let mut data = TerminalRenderData::from_terminal(&state);
        group(&mut data.cells);
        let runs: Vec<_> = data.cells.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(runs, ["!==", "->", "=", ">", "<=", "r", "e", "a", "l"]);
        assert_eq!(data.cells[0].width, 3);
        assert_eq!(state.viewport_cell(0, 1).unwrap().character(), '=');
    }

    #[test]
    fn operators_do_not_merge_across_underline_styles_or_colors() {
        let mut state = TerminalState::new(TerminalDimensions::new(16, 1).unwrap());
        TerminalParser::new()
            .advance(
                &mut state,
                b"\x1b[4:3;58:2::255:0:0m=> \x1b[4:3;58:2::255:0:0m=\x1b[58:2::0:255:0m> \x1b[4:2m=\x1b[4:3m>",
            )
            .unwrap();
        let mut data = TerminalRenderData::from_terminal(&state);
        group(&mut data.cells);
        let runs: Vec<_> = data.cells.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(runs, ["=>", " ", "=", ">", " ", "=", ">"]);
    }
}
