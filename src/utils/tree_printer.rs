//! Port of `mcdreforged/utils/tree_printer.py`.

/// Prints a tree line by line, with the lines that show its structure
#[derive(Debug, Clone, Copy, Default)]
pub struct TreePrinter {
    use_tab: bool,
    use_ascii: bool,
}

impl TreePrinter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Indent with tabs
    pub fn tab(mut self) -> Self {
        self.use_tab = true;
        self
    }

    /// Draw the structure with ascii characters only
    pub fn ascii(mut self) -> Self {
        self.use_ascii = true;
        self
    }

    pub fn print<T>(
        self,
        root: &T,
        children_getter: &dyn Fn(&T) -> Vec<T>,
        name_getter: &dyn Fn(&T) -> String,
        line_writer: &mut dyn FnMut(&str),
    ) {
        self.do_print(root, "", false, true, children_getter, name_getter, line_writer);
    }

    #[allow(clippy::too_many_arguments)]
    fn do_print<T>(
        self,
        node: &T,
        prefix: &str,
        is_last: bool,
        is_root: bool,
        children_getter: &dyn Fn(&T) -> Vec<T>,
        name_getter: &dyn Fn(&T) -> String,
        line_writer: &mut dyn FnMut(&str),
    ) {
        let item_line = match (is_root, self.use_ascii, is_last) {
            (true, _, _) => "",
            (_, true, true) => "`-- ",
            (_, true, false) => "+-- ",
            (_, false, true) => "└── ",
            (_, false, false) => "├── ",
        };
        line_writer(&format!("{prefix}{item_line}{}", name_getter(node)));

        let parent_line = if is_root {
            String::new()
        } else {
            let base = match (is_last, self.use_tab, self.use_ascii) {
                (true, true, _) => "",
                (true, false, _) => " ",
                (false, _, true) => "|",
                (false, _, false) => "│",
            };
            format!("{base}{}", if self.use_tab { "\t" } else { "   " })
        };
        let children = children_getter(node);
        let child_prefix = format!("{prefix}{parent_line}");
        for (i, child) in children.iter().enumerate() {
            self.do_print(child, &child_prefix, i == children.len() - 1, false, children_getter, name_getter, line_writer);
        }
    }
}

pub fn print_tree<T>(
    root: &T,
    children_getter: &dyn Fn(&T) -> Vec<T>,
    name_getter: &dyn Fn(&T) -> String,
    line_writer: &mut dyn FnMut(&str),
) {
    TreePrinter::new().print(root, children_getter, name_getter, line_writer);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printing() {
        let children = |node: &&str| -> Vec<&str> {
            match *node {
                "root" => vec!["a", "b"],
                "a" => vec!["a1", "a2"],
                _ => vec![],
            }
        };
        let name = |node: &&str| node.to_string();
        let mut lines = Vec::new();
        print_tree(&"root", &children, &name, &mut |line| lines.push(line.to_string()));
        assert_eq!(lines, ["root", "├── a", "│   ├── a1", "│   └── a2", "└── b"]);

        let mut lines = Vec::new();
        TreePrinter::new().ascii().print(&"root", &children, &name, &mut |line| lines.push(line.to_string()));
        assert_eq!(lines, ["root", "+-- a", "|   +-- a1", "|   `-- a2", "`-- b"]);
    }
}
