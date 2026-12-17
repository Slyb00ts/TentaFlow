// =============================================================================
// File: model.rs - strict document model of a note: exactly what the editor
//       schema holds and what the markdown dialect can write back.
// Example: let doc = Doc { blocks: vec![Block::Paragraph(vec![Inline::text("Hi")])] };
// =============================================================================

/// One note body: a sequence of top-level blocks.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Doc {
    pub blocks: Vec<Block>,
}

/// Block-level node.
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Paragraph(Vec<Inline>),
    /// Levels 1-3; deeper markdown headings stay raw blocks.
    Heading {
        level: u8,
        content: Vec<Inline>,
    },
    Blockquote(Vec<Block>),
    /// GFM alert (`> [!NOTE]`).
    Callout {
        kind: CalloutKind,
        blocks: Vec<Block>,
    },
    /// Text without its final newline; `language` is the whole info string.
    CodeBlock {
        language: String,
        text: String,
    },
    BulletList(Vec<ListItem>),
    OrderedList {
        order: u64,
        items: Vec<ListItem>,
    },
    TaskList(Vec<TaskItem>),
    Table(Table),
    HorizontalRule,
    Image(Image),
    FootnoteDefinition {
        label: String,
        blocks: Vec<Block>,
    },
    /// Syntax the dialect does not model, kept byte for byte and shown as text.
    Raw(String),
}

/// List item; the first block is always a paragraph (editor schema
/// `paragraph block*`).
#[derive(Debug, Clone, PartialEq)]
pub struct ListItem {
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskItem {
    pub checked: bool,
    pub blocks: Vec<Block>,
}

/// GFM table; `rows[0]` is the header row. Every row has `align.len()` cells.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub align: Vec<Align>,
    pub rows: Vec<Vec<Vec<Inline>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

impl Align {
    pub fn as_str(self) -> Option<&'static str> {
        match self {
            Align::None => None,
            Align::Left => Some("left"),
            Align::Center => Some("center"),
            Align::Right => Some("right"),
        }
    }

    pub fn from_name(value: &str) -> Option<Align> {
        match value {
            "left" => Some(Align::Left),
            "center" => Some(Align::Center),
            "right" => Some(Align::Right),
            _ => None,
        }
    }
}

/// `![alt](src "title"){width=N}`; `src` is usually `att:<id>`.
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub src: String,
    pub alt: String,
    pub title: Option<String>,
    pub width: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalloutKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl CalloutKind {
    pub const ALL: [CalloutKind; 5] = [
        CalloutKind::Note,
        CalloutKind::Tip,
        CalloutKind::Important,
        CalloutKind::Warning,
        CalloutKind::Caution,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            CalloutKind::Note => "note",
            CalloutKind::Tip => "tip",
            CalloutKind::Important => "important",
            CalloutKind::Warning => "warning",
            CalloutKind::Caution => "caution",
        }
    }

    pub fn from_name(value: &str) -> Option<CalloutKind> {
        CalloutKind::ALL.into_iter().find(|k| k.as_str() == value)
    }
}

/// Inline node. Atoms carry no marks.
#[derive(Debug, Clone, PartialEq)]
pub enum Inline {
    /// Never empty. A `\n` inside is a markdown soft break, kept so a note
    /// typed with single line breaks reads the same after conversion.
    Text {
        text: String,
        marks: Marks,
    },
    HardBreak,
    WikiLink(WikiTarget),
    /// `![[...]]`, drawn as a link card.
    Embed(WikiTarget),
    /// `#name`, as written (case kept).
    Tag(String),
    /// `@name`, as written.
    Mention(String),
    FootnoteRef(String),
}

impl Inline {
    pub fn text(text: impl Into<String>) -> Inline {
        Inline::Text {
            text: text.into(),
            marks: Marks::default(),
        }
    }
}

/// `Title`, `Title#Heading`, `Title|label`, `Title#Heading|label`.
#[derive(Debug, Clone, PartialEq)]
pub struct WikiTarget {
    pub target: String,
    pub anchor: Option<String>,
    pub label: Option<String>,
}

/// Marks of one text run. Marks never overlap with another mark of the same
/// type (the N4 dialect has no overlapping marks).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Marks {
    pub strong: bool,
    pub em: bool,
    pub underline: bool,
    pub strike: bool,
    pub highlight: bool,
    pub code: bool,
    pub link: Option<Link>,
    pub size: Option<Size>,
    pub color: Option<Color>,
}

impl Marks {
    pub fn is_empty(&self) -> bool {
        *self == Marks::default()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub href: String,
    pub title: Option<String>,
}

/// Text size from the design-system scale; M is the absence of the mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    S,
    L,
    Xl,
}

impl Size {
    pub const ALL: [Size; 3] = [Size::S, Size::L, Size::Xl];

    pub fn as_str(self) -> &'static str {
        match self {
            Size::S => "s",
            Size::L => "l",
            Size::Xl => "xl",
        }
    }

    pub fn from_name(value: &str) -> Option<Size> {
        Size::ALL.into_iter().find(|s| s.as_str() == value)
    }
}

/// Text colour, one of the design-system tones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    Accent,
    Info,
    Success,
    Warning,
    Danger,
}

impl Color {
    pub const ALL: [Color; 5] = [
        Color::Accent,
        Color::Info,
        Color::Success,
        Color::Warning,
        Color::Danger,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Color::Accent => "accent",
            Color::Info => "info",
            Color::Success => "success",
            Color::Warning => "warning",
            Color::Danger => "danger",
        }
    }

    pub fn from_name(value: &str) -> Option<Color> {
        Color::ALL.into_iter().find(|c| c.as_str() == value)
    }
}
