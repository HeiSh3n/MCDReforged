//! Port of `mcdreforged/utils/text_utils.py`.

use unicode_width::UnicodeWidthStr;

use super::replier::Replier;
use crate::minecraft::rtext::{MessageText, RStyle, RTextBase, RTextBuilder, RTextList};

/// A table of texts, whose columns are aligned by the display width of the texts
pub struct Table {
    rows: Vec<Vec<MessageText>>,
    has_header: bool,
}

impl Table {
    pub fn new<T: Into<MessageText>>(header: Option<Vec<T>>) -> Self {
        let has_header = header.is_some();
        Self { rows: header.map(|header| header.into_iter().map(Into::into).collect()).into_iter().collect(), has_header }
    }

    /// The amount of the columns. It panics if the table is empty
    pub fn width(&self) -> usize {
        self.rows[0].len()
    }

    pub fn height(&self) -> usize {
        self.rows.len()
    }

    /// It panics if the width of the row is not the width of the table
    pub fn add_row<T: Into<MessageText>>(&mut self, row: Vec<T>) {
        if !self.rows.is_empty() {
            assert!(self.width() == row.len(), "Table width mismatch, expected {}, new row width {}", self.width(), row.len());
        }
        self.rows.push(row.into_iter().map(Into::into).collect());
    }

    pub fn dump(&self) -> Vec<MessageText> {
        if self.rows.is_empty() {
            return Vec::new();
        }
        let cell_width = |cell: &MessageText| cell.to_plain_text().width();
        let widths: Vec<usize> =
            (0..self.width()).map(|j| self.rows.iter().map(|row| cell_width(&row[j])).max().unwrap_or(0)).collect();

        let mut lines = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            let mut items: Vec<RTextBase> = Vec::new();
            for (j, cell) in row.iter().enumerate() {
                let mut cell = cell.clone();
                if i == 0 && self.has_header {
                    cell = MessageText::RText(cell.into_rtext().style(RStyle::Bold));
                }
                let width = cell_width(&cell);
                if j != row.len() - 1 && width < widths[j] {
                    let padding = " ".repeat(widths[j] - width);
                    cell = match cell {
                        MessageText::Str(text) => MessageText::Str(text + &padding),
                        MessageText::RText(text) => {
                            MessageText::RText(RTextList::new([text, RTextBase::from(padding.as_str())]).into())
                        }
                    };
                }
                items.push(cell.into_rtext());
            }
            lines.push(MessageText::RText(RTextBase::join("   ", items)));
        }
        lines
    }

    pub fn dump_to(&self, replier: &dyn Replier) {
        for line in self.dump() {
            replier.reply(line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table() {
        let mut table = Table::new(Some(vec!["ID", "Name", "Description"]));
        assert_eq!((table.width(), table.height()), (3, 1));
        table.add_row(vec!["a", "The A", "first"]);
        table.add_row(vec!["bcdefg", "中文", "second"]);
        let lines: Vec<String> = table.dump().iter().map(MessageText::to_plain_text).collect();
        // a wide character takes two columns
        assert_eq!(lines, ["ID       Name    Description", "a        The A   first", "bcdefg   中文    second"]);
        assert!(table.dump()[0].clone().into_rtext().to_json_str().contains("\"bold\":true"));

        let mut table = Table::new(None::<Vec<&str>>);
        assert!(table.dump().is_empty());
        table.add_row(vec!["x", "y"]);
        table.add_row(vec!["long one", "z"]);
        assert_eq!(table.dump().iter().map(MessageText::to_plain_text).collect::<Vec<_>>(), ["x          y", "long one   z"]);
    }

    #[test]
    #[should_panic(expected = "Table width mismatch, expected 2, new row width 1")]
    fn table_width_mismatch() {
        let mut table = Table::new(Some(vec!["a", "b"]));
        table.add_row(vec!["c"]);
    }
}
