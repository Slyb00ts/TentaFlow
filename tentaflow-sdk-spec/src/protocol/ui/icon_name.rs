// =============================================================================
// File: protocol/ui/icon_name.rs - IconName enum (§1.2)
// Purpose: typed wire identifier for SVG sprites in tentaflow-core/www/img/
// icons.svg. Wire form is snake_case (e.g. "arrow_down"); renderer maps to
// the kebab-cased SVG symbol id ("icon-arrow-down"). 147 variants - list is
// authoritative and MUST match icons.svg symbol ids one-to-one.
// =============================================================================

wire_enum! {
    /// Whitelist of known icon names. Unknown decode → `Error{InvalidIcon}`.
    pub enum IconName {
        Add = 0 => "add",
        Alarms = 1 => "alarms",
        Alert = 2 => "alert",
        Apps = 3 => "apps",
        Arrow = 4 => "arrow",
        ArrowDown = 5 => "arrow_down",
        ArrowLeft = 6 => "arrow_left",
        ArrowOut = 7 => "arrow_out",
        ArrowRight = 8 => "arrow_right",
        ArrowUp = 9 => "arrow_up",
        Audit = 10 => "audit",
        Ban = 11 => "ban",
        BarChart = 12 => "bar_chart",
        Bell = 13 => "bell",
        Bolt = 14 => "bolt",
        Brain = 15 => "brain",
        Branch = 16 => "branch",
        Cameras = 17 => "cameras",
        Cancel = 18 => "cancel",
        Catalog = 19 => "catalog",
        ChartLine = 20 => "chart_line",
        Chat = 21 => "chat",
        Check = 22 => "check",
        ChevronDown = 23 => "chevron_down",
        ChevronLeft = 24 => "chevron_left",
        ChevronRight = 25 => "chevron_right",
        ChevronUp = 26 => "chevron_up",
        Chip = 27 => "chip",
        Clock = 28 => "clock",
        ClockGlance = 29 => "clock_glance",
        Close = 30 => "close",
        Cloud = 31 => "cloud",
        Cluster = 32 => "cluster",
        Code = 33 => "code",
        Collapse = 34 => "collapse",
        Copy = 35 => "copy",
        Core = 36 => "core",
        Cpu = 37 => "cpu",
        Cylinder = 38 => "cylinder",
        Danger = 39 => "danger",
        Dashboard = 40 => "dashboard",
        Database = 41 => "database",
        Delete = 42 => "delete",
        Desktop = 43 => "desktop",
        Docker = 44 => "docker",
        Document = 45 => "document",
        Download = 46 => "download",
        Edit = 47 => "edit",
        Evidence = 48 => "evidence",
        ExternalLink = 49 => "external_link",
        Eye = 50 => "eye",
        EyeOff = 51 => "eye_off",
        Face = 52 => "face",
        File = 53 => "file",
        FileText = 54 => "file_text",
        Filter = 55 => "filter",
        Flow = 56 => "flow",
        Folder = 57 => "folder",
        Globe = 58 => "globe",
        GlobeGrid = 59 => "globe_grid",
        Gpu = 60 => "gpu",
        GridRows = 61 => "grid_rows",
        Grip = 62 => "grip",
        Help = 63 => "help",
        Home = 64 => "home",
        HomeSimple = 65 => "home_simple",
        Host = 66 => "host",
        IfaceLan = 67 => "iface_lan",
        IfaceLoop = 68 => "iface_loop",
        IfaceTb = 69 => "iface_tb",
        IfaceVirt = 70 => "iface_virt",
        IfaceVpn = 71 => "iface_vpn",
        IfaceWifi = 72 => "iface_wifi",
        Image = 73 => "image",
        Info = 74 => "info",
        Key = 75 => "key",
        LineChart = 76 => "line_chart",
        List = 77 => "list",
        Lock = 78 => "lock",
        Locked = 79 => "locked",
        Logout = 80 => "logout",
        Management = 81 => "management",
        Max = 82 => "max",
        Meeting = 83 => "meeting",
        Message = 84 => "message",
        Mic = 85 => "mic",
        Min = 86 => "min",
        Model = 87 => "model",
        Models = 88 => "models",
        More = 89 => "more",
        Network = 90 => "network",
        NetworkSvg = 91 => "network_svg",
        Os = 92 => "os",
        Paperclip = 93 => "paperclip",
        Pause = 94 => "pause",
        Person = 95 => "person",
        Pi = 96 => "pi",
        Pin = 97 => "pin",
        Play = 98 => "play",
        Plus = 99 => "plus",
        Power = 100 => "power",
        Profiles = 101 => "profiles",
        Prompt = 102 => "prompt",
        Puzzle = 103 => "puzzle",
        Question = 104 => "question",
        RagDb = 105 => "rag_db",
        Ram = 106 => "ram",
        Record = 107 => "record",
        RecordDot = 108 => "record_dot",
        Refresh = 109 => "refresh",
        Registry = 110 => "registry",
        Rotate = 111 => "rotate",
        Rules = 112 => "rules",
        Save = 113 => "save",
        Search = 114 => "search",
        Send = 115 => "send",
        Services = 116 => "services",
        Settings = 117 => "settings",
        Settings2 = 118 => "settings2",
        Share = 119 => "share",
        Shield = 120 => "shield",
        Sparkle = 121 => "sparkle",
        Speaker = 122 => "speaker",
        SpeakerAlt = 123 => "speaker_alt",
        Star = 124 => "star",
        Stop = 125 => "stop",
        Success = 126 => "success",
        Transform = 127 => "transform",
        Trash = 128 => "trash",
        Trend = 129 => "trend",
        Unlock = 130 => "unlock",
        Unlocked = 131 => "unlocked",
        User = 132 => "user",
        Users = 133 => "users",
        Vehicle = 134 => "vehicle",
        Video = 135 => "video",
        Volume = 136 => "volume",
        Warning = 137 => "warning",
        WorkflowApp = 138 => "workflow_app",
        X = 139 => "x",
        Zap = 140 => "zap",
        Zones = 141 => "zones",
        PanelLeft = 142 => "panel_left",
        PanelRight = 143 => "panel_right",
        Sort = 144 => "sort",
        Hash = 145 => "hash",
        Focus = 146 => "focus",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_representative_icons() {
        for n in [
            IconName::Add,
            IconName::ArrowDown,
            IconName::ChevronRight,
            IconName::Cameras,
            IconName::Brain,
            IconName::Eye,
            IconName::Trash,
            IconName::Settings,
        ] {
            let mut buf = Vec::new();
            minicbor::encode(&n, &mut buf).unwrap();
            let d: IconName = minicbor::decode(&buf).unwrap();
            assert_eq!(d, n);
        }
    }

    #[test]
    fn unknown_icon_rejected() {
        let mut buf = Vec::new();
        let mut enc = minicbor::Encoder::new(&mut buf);
        enc.str("not_an_icon").unwrap();
        let res: Result<IconName, _> = minicbor::decode(&buf);
        assert!(res.is_err());
    }

    #[test]
    fn snake_case_wire_form_spot_check() {
        assert_eq!(IconName::ArrowDown.as_str(), "arrow_down");
        assert_eq!(IconName::ChevronRight.as_str(), "chevron_right");
        assert_eq!(IconName::ExternalLink.as_str(), "external_link");
    }
}
