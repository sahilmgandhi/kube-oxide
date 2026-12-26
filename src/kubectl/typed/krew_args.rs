use super::*;

// krew index list|add|remove
typed_args!(KrewIndexListArgs, "krew-oxide index list", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(KrewIndexAddArgs, "krew-oxide index add", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(KrewIndexRemoveArgs, "krew-oxide index remove", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
});
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum KrewIndexCommand {
    List(KrewIndexListArgs),
    Add(KrewIndexAddArgs),
    Remove(KrewIndexRemoveArgs),
}
#[allow(dead_code)]
impl KrewIndexCommand {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        match o.rest.get(1).map(|s| s.as_str()) {
            Some("add") => Self::Add(KrewIndexAddArgs::from_opts(o)),
            Some("remove") | Some("rm") => Self::Remove(KrewIndexRemoveArgs::from_opts(o)),
            _ => Self::List(KrewIndexListArgs::from_opts(o)),
        }
    }
    pub fn subcommand(&self) -> &'static str {
        match self {
            Self::List(_) => "list",
            Self::Add(_) => "add",
            Self::Remove(_) => "remove",
        }
    }
    pub fn args(&self) -> &[String] {
        match self {
            Self::List(a) => &a.args,
            Self::Add(a) => &a.args,
            Self::Remove(a) => &a.args,
        }
    }
}

typed_args!(KrewUpdateArgs, "krew-oxide update", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(KrewSearchArgs, "krew-oxide search", NoCommonArgs, |o| {
    #[arg(skip)]
    keyword: Option<String> = pos_skip(o, 1).into_iter().next(),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(KrewInfoArgs, "krew-oxide info", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(KrewListArgs, "krew-oxide list", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(KrewInstallArgs, "krew-oxide install", NoCommonArgs, |o| {
    #[arg(long)]
    manifest: Option<String> = v(o, &["--manifest"]),
    #[arg(long)]
    archive: Option<String> = v(o, &["--archive"]),
    plugins: Vec<String> = pos_skip(o, 1),
});
typed_args!(KrewUninstallArgs, "krew-oxide uninstall", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(KrewUpgradeArgs, "krew-oxide upgrade", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(KrewVersionArgs, "krew-oxide version", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(KrewOutdatedArgs, "krew-oxide outdated", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 0),
});
typed_args!(KrewHelpArgs, "krew-oxide help", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum KrewCommand {
    Index(KrewIndexCommand),
    Update(KrewUpdateArgs),
    Search(KrewSearchArgs),
    Info(KrewInfoArgs),
    List(KrewListArgs),
    Install(KrewInstallArgs),
    Uninstall(KrewUninstallArgs),
    Upgrade(KrewUpgradeArgs),
    Version(KrewVersionArgs),
    Outdated(KrewOutdatedArgs),
    Help(KrewHelpArgs),
}
#[allow(dead_code)]
impl KrewCommand {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        // Standard krew aliases (#159).
        let alias_first = o.rest.first().map(|s| s.as_str()).unwrap_or("");
        let alias_second = o.rest.get(1).map(|s| s.as_str()).unwrap_or("");
        let alias = match (alias_first, alias_second) {
            ("ls", _) => "list",
            ("rm", _) | ("remove", _) => "uninstall",
            ("index", "ls") => "index list",
            ("index", "rm") => "index remove",
            _ => alias_first,
        };
        match alias {
            "index" => Self::Index(KrewIndexCommand::from_opts(o)),
            "update" => Self::Update(KrewUpdateArgs::from_opts(o)),
            "search" => Self::Search(KrewSearchArgs::from_opts(o)),
            "info" => Self::Info(KrewInfoArgs::from_opts(o)),
            "list" => Self::List(KrewListArgs::from_opts(o)),
            "uninstall" => Self::Uninstall(KrewUninstallArgs::from_opts(o)),
            "upgrade" => Self::Upgrade(KrewUpgradeArgs::from_opts(o)),
            "version" => Self::Version(KrewVersionArgs::from_opts(o)),
            "outdated" => Self::Outdated(KrewOutdatedArgs::from_opts(o)),
            "help" => Self::Help(KrewHelpArgs::from_opts(o)),
            _ => Self::Install(KrewInstallArgs::from_opts(o)),
        }
    }
    pub fn subcommand(&self) -> &'static str {
        match self {
            Self::Index(_) => "index",
            Self::Update(_) => "update",
            Self::Search(_) => "search",
            Self::Info(_) => "info",
            Self::List(_) => "list",
            Self::Install(_) => "install",
            Self::Uninstall(_) => "uninstall",
            Self::Upgrade(_) => "upgrade",
            Self::Version(_) => "version",
            Self::Outdated(_) => "outdated",
            Self::Help(_) => "help",
        }
    }
    pub fn args(&self) -> &[String] {
        match self {
            Self::Index(a) => a.args(),
            Self::Update(a) => &a.args,
            Self::Search(a) => &a.args,
            Self::Info(a) => &a.args,
            Self::List(a) => &a.args,
            Self::Install(a) => &a.plugins,
            Self::Uninstall(a) => &a.args,
            Self::Upgrade(a) => &a.args,
            Self::Version(a) => &a.args,
            Self::Outdated(_) => &[],
            Self::Help(a) => &a.args,
        }
    }
}

// ---- top-level typed command ----
