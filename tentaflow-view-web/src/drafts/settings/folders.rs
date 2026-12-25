// =============================================================================
// File: tentaflow-view-web/src/drafts/settings/folders.rs
// Purpose: Choosing a folder on the server, from the disks it has.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::data::{Field, FieldKind, Id, Memory, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::grid::{self, Column, Grid, Options, Role, Select, View};
use tentaflow_view::node::text;
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Str};

/// A folder: where it is, and how much room its disk has when it is a disk.
const FOLDERS: [(&str, &str); 14] = [
    ("/srv", "1,1 TB wolne z 3,6 TB"),
    ("/srv/tentaflow", ""),
    ("/srv/tentaflow/modele", ""),
    ("/srv/tentaflow/nagrania", ""),
    ("/srv/kopie", ""),
    ("/mnt/nagrania", "5,2 TB wolne z 8 TB"),
    ("/mnt/nagrania/kamery", ""),
    ("/mnt/nagrania/2025", ""),
    ("/mnt/szybki", "620 GB wolne z 2 TB"),
    ("/mnt/szybki/tentaflow", ""),
    ("/mnt/usb", "12,4 TB wolne z 14 TB"),
    ("/mnt/usb/archiwum", ""),
    ("/mnt/usb/przenosiny", ""),
    ("/mnt/usb/przenosiny/2025-11", ""),
];

#[derive(Clone, Debug)]
pub enum FoldersMsg {
    Grid(grid::Msg),
    New,
    Name(FormMsg),
    Make,
    Leave,
}

pub struct Folders {
    locale: Locale,
    all: Vec<(Str, &'static str)>,
    here: Str,
    grid: Nested<Grid>,
    /// The name of a new one, while it is typed.
    name: Option<Form>,
}

fn above(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(above, _)| above)
}

fn table(all: &[(Str, &'static str)], here: &Str, locale: &Locale) -> Grid {
    let mut memory = Memory::new(vec![Field::new("name", "Katalog", FieldKind::Text), Field::new("room", "Miejsce", FieldKind::Text)]).tree().read_only();
    for (path, room) in all {
        let disk = !all.iter().any(|(own, _)| &**own == above(path));
        let name = if disk { path.clone() } else { path.rsplit('/').next().unwrap_or("").into() };
        let values = vec![Value::Text(name), if room.is_empty() { Value::Missing } else { Value::Text((*room).into()) }];
        match disk {
            true => memory.push(Id::Text(path.clone()), values),
            false => memory.push_under(&Id::Text(above(path).into()), Id::Text(path.clone()), values),
        }
    }
    let columns = vec![Column::new("name", 260.0).grow(1.0).role(Role::Title), Column::new("room", 190.0).blank().role(Role::Fact)];
    let options = Options { label: "Katalogi na serwerze".into(), views: vec![View::Tree], select: Select::One, bare: true, ..Options::default() };
    let mut grid = Grid::new(Rc::new(memory), columns, options, locale.clone());
    let mut open = Vec::new();
    let mut path: &str = above(here);
    while !path.is_empty() {
        open.push(Id::Text(path.into()));
        path = above(path);
    }
    grid.feed().open_at_first(open);
    grid.choose(&Id::Text(here.clone()));
    grid
}

impl Folders {
    pub fn new(here: &str, locale: Locale) -> Folders {
        let all: Vec<(Str, &'static str)> = FOLDERS.iter().map(|(path, room)| (Str::from(*path), *room)).collect();
        let here: Str = here.into();
        Folders { grid: Nested::new("folders", table(&all, &here, &locale)), all, here, name: None, locale }
    }

    pub fn here(&self) -> &Str {
        &self.here
    }
}

impl Control for Folders {
    type Msg = FoldersMsg;

    fn view(&self) -> Node<FoldersMsg> {
        let under = match &self.name {
            Some(form) => parts::line([
                form.view(None).map(FoldersMsg::Name).with_class("tv-form tv-grows"),
                Button::new("Utwórz").sends(FoldersMsg::Make),
                Button::new("Anuluj").weight(Weight::Quiet).sends(FoldersMsg::Leave),
            ]),
            None => parts::line([text("tv-mono", self.here.clone()), tentaflow_view::node::boxed("tv-space"), Button::new("Nowy katalog").icon("plus").small().sends(FoldersMsg::New)]),
        };
        parts::stack([tentaflow_view::node::boxed("tv-folders").child(self.grid.view(FoldersMsg::Grid)), under])
    }

    fn update(&mut self, message: FoldersMsg, cx: &mut Cx<FoldersMsg>) {
        match message {
            FoldersMsg::Grid(message) => {
                for (name, data) in self.grid.update(message, cx, FoldersMsg::Grid) {
                    let ids = data.iter().find_map(|(_, value)| if let Value::Many(ids) = value { ids.first().cloned() } else { None });
                    if let ("pick", Some(id)) = (name, ids) {
                        self.here = id;
                    }
                }
            }
            FoldersMsg::New => {
                let form = Form::new("name", vec![Field::new("name", &format!("Nowy katalog w {}", self.here), FieldKind::Text).required().hint("tentaflow-modele")].into(), self.locale.clone());
                cx.focus(form.key("name"));
                self.name = Some(form);
            }
            FoldersMsg::Name(message) => {
                if let Some(form) = &mut self.name {
                    cx.inside(FoldersMsg::Name, |cx| form.update(message, cx));
                }
            }
            FoldersMsg::Make => {
                let Some(values) = self.name.as_mut().and_then(|form| form.read(None, cx)) else { return };
                let path: Str = format!("{}/{}", self.here, values[0].1.text().unwrap_or("")).into();
                self.all.push((path.clone(), ""));
                self.here = path;
                self.grid = Nested::new("folders", table(&self.all, &self.here, &self.locale));
                self.name = None;
            }
            FoldersMsg::Leave => self.name = None,
        }
    }
}
