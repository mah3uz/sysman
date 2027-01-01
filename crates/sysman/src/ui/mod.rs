use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

pub mod actions;
pub mod ask;
pub mod ask_window;
pub mod assistants;
pub mod closing;
pub mod context;
pub mod did;
pub mod events;
pub mod keys_sheet;
pub mod looks;
pub mod lookup;
#[cfg(test)]
mod named;
pub mod now;
pub mod palette;
pub mod places;
pub mod raise;
pub mod requests;
pub mod settings;
pub mod shell;
pub mod theme;
pub mod views;
pub mod widgets;
pub mod windows;

gpui_kit_assets::icon_assets!(
    AppIcons,
    [
        Gauge,
        List,
        Monitor,
        Zap,
        Network,
        HardDrive,
        Cpu,
        Activity,
        Lightbulb,
        Layers,
        Timer,
        Info,
        Maximize2,
        Clock,
        Globe,
        Thermometer,
        ChartColumnStacked,
        ArrowDown,
        ArrowUp,
        Database,
        Flame,
        Search,
        ListTree,
        ChevronRight,
        ChevronDown,
        MemoryStick,
        FileText,
        ClipboardList,
        Bookmark,
        Folder,
        AppWindow,
        SquareTerminal,
        Wifi,
        EthernetPort,
        Waypoints,
        Settings,
        ArrowLeftRight,
        Plug,
        ChartLine,
        HeartPulse,
        ChartArea,
        CircleCheck,
        SlidersHorizontal,
        Blocks,
        X,
        Lock,
        Pencil,
        PencilLine,
        Trash,
        Mouse,
        Keyboard,
        Headphones,
        Gamepad2,
        Battery,
        BatteryFull,
        BatteryMedium,
        BatteryLow,
        BatteryCharging,
        Laptop,
        ChevronLeft,
        Calendar,
        ZoomIn,
        ZoomOut,
        Pause,
        Play,
        LayoutGrid,
        LayoutList,
        RefreshCw,
        PanelLeft,
        PanelRight,
        Ellipsis,
        EllipsisVertical,
        StepBack,
        StepForward,
        Pin,
        PinOff,
        Crosshair,
        Plus,
        ListFilter,
        PcCase,
        Gpu,
        Bluetooth,
        Usb,
        Volume2,
        CircuitBoard,
        ShieldCheck,
        LayoutDashboard,
        Share,
        Fan,
        Copy,
        Radio,
        Sparkles,
        Building2,
        CircleX,
        TrendingUp,
        ChartColumn,
        Skull,
        Columns3,
        CircleStop,
        Paperclip,
        Camera,
        Image,
        CircleSlash,
        LifeBuoy,
        Bot,
        Hand,
        Router,
        User,
        KeyRound,
        Hourglass,
        Unplug,
        Link,
        Unlink,
        Film,
        Image,
        Music,
        Archive,
        ListChecks,
        FileCode,
        ScrollText,
        MessageCircleQuestionMark,
        ChartGantt,
        PictureInPicture2,
        RotateCcw,
        Eye,
        Map,
        FolderOpen,
        ExternalLink,
        ArrowRight,
        Check,
        TriangleAlert,
        ArrowDownUp,
        DoorOpen,
    ]
);

pub fn open_settings(cx: &mut gpui::App) {
    settings::open(cx);
}

/// Our icons first, then the component library's own.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match AppIcons.load(path)? {
            Some(bytes) => Ok(Some(bytes)),
            None => gpui_kit_assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = AppIcons.list(path)?;
        paths.extend(gpui_kit_assets::Assets.list(path)?);
        Ok(paths)
    }
}
