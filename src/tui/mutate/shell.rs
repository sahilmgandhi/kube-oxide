// SPDX-License-Identifier: Apache-2.0
//! Shell detection and context-aware plugin variable
//! substitution (split from mutate.rs, #87).

/// Single-pass plugin variable substitution: inserted values are
/// never rescanned, so a cluster-controlled image/filter/context
/// containing `$NAME`/`$IMAGE` cannot trigger a second round of
/// substitution (chained `.replace()` calls could).
fn is_shell_name(token: &str) -> bool {
    let base = token.rsplit('/').next().unwrap_or(token);
    let base = base.trim_prefix('-');
    matches!(
        base,
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "mksh" | "ash" | "fish" | "csh" | "tcsh"
    )
}

/// Scan shell options for `-c`: `Some(Some(i))` = script is
/// args[i] (attached `-cscript` counts as its own arg),
/// `Some(None)` = `-c` with no script arg, `None` = no `-c`
/// before the first operand (script file / `--`).
fn shell_c_script(args: &[String]) -> Option<Option<usize>> {
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            return None;
        }
        if matches!(
            arg.as_str(),
            "-o" | "+o" | "-O" | "+O" | "--rcfile" | "--init-file"
        ) {
            i += 2;
            continue;
        }
        if arg.len() > 1 && (arg.starts_with('-') || arg.starts_with('+')) && !arg.starts_with("--")
        {
            if arg.starts_with('-')
                && let Some(pos) = arg.find('c')
                && arg[1..pos].chars().all(|c| c.is_ascii_alphabetic())
            {
                if pos + 1 < arg.len() {
                    return Some(Some(i));
                }
                // Options may follow -c (`sh -c -- script`,
                // `sh -c -e script`, `sh +e -c script`): the
                // script is the first non-option after them.
                let mut j = i + 1;
                while j < args.len() {
                    let a = &args[j];
                    if a == "--" {
                        j += 1;
                        break;
                    }
                    if matches!(a.as_str(), "-o" | "+o" | "-O" | "+O") {
                        j += 2;
                        continue;
                    }
                    if a.len() > 1
                        && (a.starts_with('-') || a.starts_with('+'))
                        && a[1..].chars().all(|c| c.is_ascii_alphabetic())
                    {
                        j += 1;
                        continue;
                    }
                    break;
                }
                return Some(args.get(j).map(|_| j));
            }
            i += 1;
            continue;
        }
        if arg == "--command" {
            return Some(args.get(i + 1).map(|_| i + 1));
        }
        if arg.starts_with("--command=") {
            return Some(Some(i));
        }
        if arg.starts_with("--") {
            i += 1;
            continue;
        }
        return None;
    }
    None
}

/// Find a shell `-c` invocation: direct (`sh -c script`),
/// through wrappers / remote-exec shapes (`env FOO=1 bash -c
/// script`, `sudo sh -c script`, `timeout 5 sh -c script`,
/// `busybox sh -c script`, `kubectl exec pod -- sh -c script`,
/// `docker run img sh -c script`), `su`/`runuser`/`sg`/
/// `flock -c script`, and remote-command wrappers whose
/// trailing args are joined and run by a shell (`ssh host
/// echo $IMAGE`, `watch echo $IMAGE`). Detection runs on the
/// substituted command/args, so a variable resolving to `sh`
/// or `-c` is still caught. Returns the script arg indices;
/// the outer `Option` distinguishes "shell with no script".
fn plugin_shell_invocation(command: &str, args: &[String]) -> Option<Vec<usize>> {
    // Interpreter program strings (`python3 -c`, `perl -e`,
    // `ruby -e`, `node -e`): a substituted cluster value is
    // code there exactly as in `sh -c`, so quote it the same
    // way. (Shell single-quote encoding inside a program
    // string is inert-or-syntax-error, never execution.)
    if let Some(script) = interpreter_script(command, args, 0)
        && !script.is_empty()
    {
        return Some(script);
    }
    if is_shell_name(command) {
        return shell_c_script(args).map(|script| script.into_iter().collect());
    }
    let base = command.rsplit('/').next().unwrap_or(command);
    if matches!(base, "su" | "runuser" | "sg" | "flock") {
        for (i, arg) in args.iter().enumerate() {
            if arg.starts_with("--command=") {
                return Some(vec![i]);
            }
            if arg.starts_with("-c") && arg.len() > 2 {
                // Attached script: `su -c<script>`.
                return Some(vec![i]);
            }
            if arg == "--command"
                || (arg.len() > 1
                    && arg.starts_with('-')
                    && !arg.starts_with("--")
                    && arg[1..].ends_with('c'))
            {
                return Some(args.get(i + 1).map(|_| i + 1).into_iter().collect());
            }
        }
        return None;
    }
    if matches!(base, "ssh" | "mosh") {
        // First operand is the host; everything after it is
        // joined with spaces and executed by the remote shell.
        let mut i = 0;
        while i < args.len() {
            let arg = &args[i];
            if arg == "--" {
                i += 1;
                break;
            }
            if arg.len() > 1 && arg.starts_with('-') {
                // Option cluster: a value-taking option at the
                // end of the cluster consumes the next arg.
                let cluster = &arg[1..];
                if cluster
                    .chars()
                    .last()
                    .is_some_and(|c| "bcDEeFIiJLlmOopQRSWw".contains(c))
                    && !cluster.contains('=')
                {
                    i += 1;
                }
                i += 1;
                continue;
            }
            break;
        }
        // i is the host (or past the end); remote command
        // words follow it.
        return if i + 1 < args.len() {
            Some((i + 1..args.len()).collect())
        } else {
            None
        };
    }
    if base == "watch" {
        // `watch cmd args...` runs the joined words via
        // `sh -c`, unless -x/--exec (direct exec).
        if args.iter().any(|a| a == "-x" || a == "--exec") {
            return None;
        }
        let mut i = 0;
        while i < args.len() {
            let arg = &args[i];
            if arg == "--" {
                i += 1;
                break;
            }
            if arg == "-n" || arg == "--interval" {
                i += 2;
                continue;
            }
            if arg.len() > 1 && arg.starts_with('-') {
                i += 1;
                continue;
            }
            break;
        }
        return if i < args.len() {
            Some((i..args.len()).collect())
        } else {
            None
        };
    }
    // Wrapped shapes: `env python3 -c ...`, `sudo ssh host
    // ...`, `kubectl exec pod -- node -e ...`, `sudo su -c
    // ...`. Scan args for the inner command token.
    for (i, arg) in args.iter().enumerate() {
        if is_shell_name(arg)
            && let Some(script) = shell_c_script(&args[i + 1..])
        {
            return Some(script.map(|j| i + 1 + j).into_iter().collect());
        }
        if let Some(script) = interpreter_script(arg, &args[i + 1..], i + 1)
            && !script.is_empty()
        {
            return Some(script);
        }
        let base = arg.rsplit('/').next().unwrap_or(arg);
        if matches!(base, "ssh" | "mosh" | "su" | "runuser" | "sg" | "flock")
            && let Some(script) = plugin_shell_invocation(arg, &args[i + 1..])
        {
            return Some(script.into_iter().map(|j| i + 1 + j).collect());
        }
    }
    None
}

/// Interpreter program string (`python3 -c`, `node -e`, ...)
/// at `command`, script indices offset by `offset` in the
/// caller's args. `None` when not an interpreter invocation.
fn interpreter_script(command: &str, args: &[String], offset: usize) -> Option<Vec<usize>> {
    let base = command.rsplit('/').next().unwrap_or(command);
    let base = base.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    if !matches!(base, "python" | "perl" | "ruby" | "node" | "php" | "lua") {
        return None;
    }
    for (i, arg) in args.iter().enumerate() {
        if matches!(arg.as_str(), "-c" | "-e" | "--eval") {
            return Some(
                args.get(i + 1)
                    .map(|_| offset + i + 1)
                    .into_iter()
                    .collect(),
            );
        }
        if (arg.starts_with("-c") || arg.starts_with("-e")) && arg.len() > 2 {
            return Some(vec![offset + i]);
        }
        if !arg.starts_with('-') {
            break;
        }
    }
    Some(Vec::new())
}

#[cfg(test)]
pub(super) fn plugin_is_shell(command: &str, args: &[String]) -> bool {
    plugin_shell_invocation(command, args).is_some()
}

pub(super) fn plugin_shell_script_indices(command: &str, args: &[String]) -> Vec<usize> {
    plugin_shell_invocation(command, args).unwrap_or_default()
}

#[cfg(test)]
pub(super) fn plugin_shell_script_index(command: &str, args: &[String]) -> Option<usize> {
    plugin_shell_script_indices(command, args)
        .into_iter()
        .next()
}

fn shell_safe_value(value: &str) -> bool {
    !value.is_empty()
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '@' | '%' | '+' | '=' | ':' | ',' | '.' | '/' | '-')
        })
}

/// POSIX single-quote a value for embedding in a shell string.
/// Values made only of shell-safe characters pass through
/// unchanged, so `"$IMAGE"` / `$IMAGE` with a normal image ref
/// render exactly as before.
fn shell_quote_value(value: &str) -> String {
    if shell_safe_value(value) {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Encode a value as a `printf` octal command substitution:
/// no byte of the value appears literally, so it is inert in
/// contexts where single-quoting is not (arithmetic expansion
/// still expands `$()` inside quotes, backquote preprocessing
/// still terminates on a quoted backtick, an unquoted heredoc
/// still expands `$()` inside quotes).
fn shell_printf_encode(value: &str) -> String {
    let mut out = String::from("\"$(command printf '");
    for byte in value.bytes() {
        out.push_str(&format!("\\{byte:03o}"));
    }
    out.push_str("')\"");
    out
}

/// Shell lexical context at a substitution point (#110).
#[derive(Clone, PartialEq)]
enum ShellFrame {
    Normal,
    Single,
    AnsiSingle,
    Double,
    Backquote,
    CommandSub {
        paren_depth: usize,
    },
    ParamExp {
        brace_depth: usize,
    },
    Arithmetic {
        terminator: &'static str,
    },
    Comment,
    Heredoc {
        delimiter: String,
        quoted: bool,
        strip_tabs: bool,
        at_line_start: bool,
    },
}

/// Encode one substituted value for the shell context it lands
/// in. The old code single-quoted unconditionally, which is
/// inert unquoted but literal inside `"..."` / `'...'`, where
/// a crafted `$(...)` still executed. Now: safe values pass
/// through; unsafe values are single-quoted, closing and
/// reopening any surrounding quote so the quoting is real
/// (`echo "$IMAGE"` -> `echo ""'$(id)'""`); comment and
/// heredoc contexts get their own treatment (a newline ends
/// a comment, a delimiter line ends a heredoc).
fn shell_encode_value(value: &str, stack: &[ShellFrame], escaped: bool) -> String {
    match stack.last() {
        Some(ShellFrame::Comment) => {
            let in_backquote = stack.contains(&ShellFrame::Backquote);
            return value
                .chars()
                .map(|c| {
                    if c == '\n' || c == '\r' || (in_backquote && c == '`') {
                        ' '
                    } else {
                        c
                    }
                })
                .collect();
        }
        Some(ShellFrame::Heredoc {
            delimiter,
            quoted,
            strip_tabs,
            ..
        }) => {
            let is_delimiter_line = |line: &str| {
                let line = if *strip_tabs {
                    line.trim_start_matches('\t')
                } else {
                    line
                };
                line == delimiter
            };
            let has_delimiter_line = value.lines().any(is_delimiter_line);
            let sanitize_delimiter_lines = |text: &str| -> String {
                text.split_inclusive('\n')
                    .map(|part| {
                        let line = part.trim_suffix('\n');
                        if is_delimiter_line(line) {
                            format!(" {part}")
                        } else {
                            part.to_string()
                        }
                    })
                    .collect()
            };
            if *quoted {
                // No expansion in a quoted heredoc: the value
                // is literal text, except a delimiter line in
                // it would end the heredoc early and the rest
                // would run as commands.
                return if has_delimiter_line {
                    sanitize_delimiter_lines(value)
                } else {
                    value.to_string()
                };
            }
            if escaped {
                // `\$IMAGE` in a heredoc: literal `$` already
                // emitted; escape the value's expansion chars.
                // Each enclosing backquote halves backslash
                // runs before the heredoc is read, so scale
                // the escapes to survive it (#127).
                let backquotes = stack
                    .iter()
                    .filter(|f| matches!(f, ShellFrame::Backquote))
                    .count();
                let esc = "\\".repeat(1 << backquotes.min(20));
                let escaped_value = value
                    .replace('\\', &format!("{esc}{esc}"))
                    .replace('$', &format!("{esc}$"))
                    .replace('`', &format!("{esc}`"));
                return if has_delimiter_line {
                    sanitize_delimiter_lines(&escaped_value)
                } else {
                    escaped_value
                };
            }
            if shell_safe_value(value) && !has_delimiter_line {
                return value.to_string();
            }
            return shell_printf_encode(value);
        }
        _ => {}
    }
    if shell_safe_value(value) {
        return value.to_string();
    }
    // Arithmetic expansion expands $() even inside quotes
    // unless a command substitution intervenes; backquote
    // preprocessing terminates on a backtick even inside
    // single quotes and rewrites \$ / \` / \\. A heredoc
    // inside backquotes is not tracked as a heredoc frame,
    // so a substitution there may land in a heredoc body
    // where single quotes are literal and `$(...)` in a
    // single-quoted value would still expand: printf-encode
    // every unsafe value inside backquotes.
    let arithmetic_active = stack
        .iter()
        .rev()
        .take_while(|f| !matches!(f, ShellFrame::CommandSub { .. } | ShellFrame::Backquote))
        .any(|f| matches!(f, ShellFrame::Arithmetic { .. }));
    // Inside ${...} single quotes are literal even within
    // double quotes ("${FOO:-'$(cmd)'}" executes), so
    // printf-encode there too.
    let needs_printf = arithmetic_active
        || value.contains('\0')
        || stack.contains(&ShellFrame::Backquote)
        || stack
            .iter()
            .any(|f| matches!(f, ShellFrame::ParamExp { .. }));
    let core = if needs_printf {
        shell_printf_encode(value)
    } else {
        shell_quote_value(value)
    };
    match stack.last() {
        Some(ShellFrame::Single) => format!("'{core}'"),
        Some(ShellFrame::AnsiSingle) => format!("'{core}$'"),
        Some(ShellFrame::Double) => format!("\"{core}\""),
        _ => core,
    }
}

/// Match a plugin variable at the start of `text`: `$IMAGE`
/// or `${IMAGE}`. Longest token first (`$NAME` is a prefix of
/// `$NAMESPACE`). Returns (bytes consumed, value).
/// `$!VAR` negation (#155): emit `$VAR` literally so the shell
/// (or the command) sees its own variable, unsubstituted.
/// Returns bytes consumed and the literal name.
fn match_negated_var(text: &str) -> Option<(usize, &str)> {
    let rest = text.strip_prefix("$!")?;
    let len = rest
        .char_indices()
        .take_while(|(i, c)| c.is_ascii_alphanumeric() || *c == '_' || (*i > 0 && *c == '-'))
        .map(|(i, c)| i + c.len_utf8())
        .last()?;
    let name = &rest[..len];
    name.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        .then_some((2 + len, name))
}

fn match_plugin_var<'a>(text: &str, vars: &[(&str, &'a str)]) -> Option<(usize, &'a str)> {
    if let Some(rest) = text.strip_prefix("${") {
        return vars
            .iter()
            .filter_map(|(token, value)| {
                let name = token.strip_prefix('$')?;
                rest.strip_prefix(name)
                    .and_then(|tail| tail.strip_prefix('}'))
                    .map(|_| (text.len() - tail_len(rest, name), *value))
            })
            .max_by_key(|(consumed, _)| *consumed);
    }
    vars.iter()
        .filter(|(token, _)| text.starts_with(token))
        .max_by_key(|(token, _)| token.len())
        .map(|(token, value)| (token.len(), *value))
}

fn tail_len(rest: &str, name: &str) -> usize {
    // Bytes after `${NAME}` in the original text.
    rest.len() - name.len() - 1
}

/// Parse a heredoc operator at the start of `text` (`<<EOF`,
/// `<<- 'EOF'`, `<<"EOF"`, `<<\EOF`): (bytes consumed,
/// delimiter, quoted, strip_tabs). `<<<` herestrings and
/// `<<(` process substitutions are not heredocs.
fn parse_heredoc_operator(text: &str) -> Option<(usize, String, bool, bool)> {
    let rest = text.strip_prefix("<<")?;
    if rest.starts_with('<') || rest.starts_with('(') {
        return None;
    }
    let (strip_tabs, rest) = match rest.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    let rest = rest.trim_start_matches([' ', '\t']);
    let skipped = text.len() - rest.len();
    if let Some(quote) = rest.chars().next().filter(|c| *c == '\'' || *c == '"') {
        let inner = &rest[quote.len_utf8()..];
        let end = inner.find(quote)?;
        let delimiter = &inner[..end];
        if delimiter.is_empty() || delimiter.contains('\n') {
            return None;
        }
        return Some((
            skipped + quote.len_utf8() + end + quote.len_utf8(),
            delimiter.to_string(),
            true,
            strip_tabs,
        ));
    }
    let (quoted, rest) = match rest.strip_prefix('\\') {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    let word_len = rest
        .char_indices()
        .take_while(|(i, c)| c.is_ascii_alphanumeric() || *c == '_' || (*i > 0 && *c == '.'))
        .map(|(i, c)| i + c.len_utf8())
        .last()?;
    let delimiter = &rest[..word_len];
    if !delimiter
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
    {
        return None;
    }
    Some((
        text.len() - rest.len() + word_len,
        delimiter.to_string(),
        quoted,
        strip_tabs,
    ))
}

pub(super) fn substitute_plugin_vars(text: &str, vars: &[(&str, &str)]) -> String {
    substitute_plugin_vars_shell(text, vars, false)
}

pub(super) fn substitute_plugin_vars_shell(
    text: &str,
    vars: &[(&str, &str)],
    shell: bool,
) -> String {
    if !shell {
        return substitute_verbatim(text, vars);
    }
    // Shell string: scan the template tracking lexical
    // context so each value is encoded for where it lands.
    ShellScanner::new(text.len()).scan(text, vars)
}

/// Direct-exec argv: verbatim single-pass substitution.
fn substitute_verbatim(text: &str, vars: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('$') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        if let Some((consumed, name)) = match_negated_var(tail) {
            out.push('$');
            out.push_str(name);
            rest = &tail[consumed..];
            continue;
        }
        match match_plugin_var(tail, vars) {
            Some((consumed, value)) => {
                out.push_str(value);
                rest = &tail[consumed..];
            }
            None => {
                out.push('$');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Lexical scanner state for shell-string substitution.
struct ShellScanner {
    out: String,
    stack: Vec<ShellFrame>,
    pending_heredocs: std::collections::VecDeque<(String, bool, bool)>,
    i: usize,
    in_word: bool,
}

impl ShellScanner {
    fn new(capacity: usize) -> Self {
        Self {
            out: String::with_capacity(capacity),
            stack: vec![ShellFrame::Normal],
            pending_heredocs: std::collections::VecDeque::new(),
            i: 0,
            in_word: false,
        }
    }

    fn scan(mut self, text: &str, vars: &[(&str, &str)]) -> String {
        while self.i < text.len() {
            self.step(text, vars);
        }
        self.out
    }

    fn step(&mut self, text: &str, vars: &[(&str, &str)]) {
        if self.try_heredoc_end(text) || self.try_substitute(text, vars) {
            return;
        }
        let rest = &text[self.i..];
        let ch = rest.chars().next().unwrap();
        let frame = self.stack.last().cloned().unwrap();
        if self.try_backslash_substitute(text, vars, &frame, ch) {
            return;
        }
        self.scan_frame(text, &frame, ch);
    }

    fn copy_n(&mut self, text: &str, n: usize) {
        self.out.push_str(&text[self.i..self.i + n]);
        self.i += n;
    }

    fn copy_char(&mut self, ch: char) {
        self.out.push(ch);
        self.i += ch.len_utf8();
    }

    fn start_heredoc_body(&mut self) {
        if let Some((delimiter, quoted, strip_tabs)) = self.pending_heredocs.pop_front() {
            self.stack.push(ShellFrame::Heredoc {
                delimiter,
                quoted,
                strip_tabs,
                at_line_start: true,
            });
        }
    }

    fn mark_heredoc_line_start(&mut self) {
        if let Some(ShellFrame::Heredoc { at_line_start, .. }) = self.stack.last_mut() {
            *at_line_start = self.out.ends_with('\n');
        }
    }

    /// Heredoc delimiter line ends the body.
    fn try_heredoc_end(&mut self, text: &str) -> bool {
        let rest = &text[self.i..];
        let line_end = match self.stack.last() {
            Some(ShellFrame::Heredoc {
                delimiter,
                strip_tabs,
                at_line_start: true,
                ..
            }) => {
                let line_end = rest.find('\n').unwrap_or(rest.len());
                let line = &rest[..line_end];
                let cmp = if *strip_tabs {
                    line.trim_start_matches('\t')
                } else {
                    line
                };
                (cmp == delimiter.as_str()).then_some(line_end)
            }
            _ => None,
        };
        let Some(line_end) = line_end else {
            return false;
        };
        self.stack.pop();
        self.copy_n(text, line_end);
        if self.i < text.len() {
            self.out.push('\n');
            self.i += 1;
            self.start_heredoc_body();
        }
        self.in_word = false;
        true
    }

    /// Plugin variable substitution.
    fn try_substitute(&mut self, text: &str, vars: &[(&str, &str)]) -> bool {
        let rest = &text[self.i..];
        if !rest.starts_with('$') {
            return false;
        }
        if let Some((consumed, name)) = match_negated_var(rest) {
            self.out.push('$');
            self.out.push_str(name);
            self.mark_heredoc_line_start();
            self.i += consumed;
            self.in_word = true;
            return true;
        }
        let Some((consumed, value)) = match_plugin_var(rest, vars) else {
            return false;
        };
        self.out
            .push_str(&shell_encode_value(value, &self.stack, false));
        self.mark_heredoc_line_start();
        self.i += consumed;
        self.in_word = true;
        true
    }

    fn try_backslash_substitute(
        &mut self,
        text: &str,
        vars: &[(&str, &str)],
        frame: &ShellFrame,
        ch: char,
    ) -> bool {
        // `\$IMAGE`: literal `\`, then the encoded value.
        // Emit `\\` so the backslash cannot escape the
        // encoded value's opening quote / `\$` and let a
        // crafted value break out (#127); in a quoted
        // heredoc `\` is already literal, so keep it single.
        // Each enclosing backquote halves backslash runs
        // before the inner shell parses them, so double the
        // count per backquote level.
        // An unquoted heredoc copies backslashes one by one,
        // so handle a whole run before the variable there:
        // copying all but the last left an even run (`\\$`)
        // paired off against the encoded value's `\$`, and
        // a `$(...)` value executed. Round the run up to
        // even so it collapses to ceil(run / 2) literal
        // backslashes ahead of the escaped value.
        let rest = &text[self.i..];
        let run = if ch == '\\' && matches!(frame, ShellFrame::Heredoc { quoted: false, .. }) {
            rest.bytes().take_while(|b| *b == b'\\').count()
        } else if ch == '\\' {
            1
        } else {
            0
        };
        let after = &rest[run..];
        if ch != '\\'
            || matches!(frame, ShellFrame::Single | ShellFrame::Comment)
            || !after.starts_with('$')
        {
            return false;
        }
        let Some((consumed, value)) = match_plugin_var(after, vars) else {
            return false;
        };
        let backquotes = self
            .stack
            .iter()
            .filter(|f| matches!(f, ShellFrame::Backquote))
            .count()
            .min(20);
        let count = if matches!(frame, ShellFrame::Heredoc { quoted: true, .. }) {
            1 << backquotes
        } else if matches!(frame, ShellFrame::Heredoc { quoted: false, .. }) {
            (run + run % 2) * (1 << backquotes)
        } else {
            1 << (backquotes + 1)
        };
        self.out.push_str(&"\\".repeat(count));
        self.out
            .push_str(&shell_encode_value(value, &self.stack, true));
        self.mark_heredoc_line_start();
        self.i += run + consumed;
        self.in_word = true;
        true
    }

    fn scan_frame(&mut self, text: &str, frame: &ShellFrame, ch: char) {
        match frame {
            ShellFrame::Normal
            | ShellFrame::CommandSub { .. }
            | ShellFrame::ParamExp { .. }
            | ShellFrame::Arithmetic { .. } => self.scan_normal_like(text, frame, ch),
            _ => self.scan_quoted(text, frame, ch),
        }
    }

    fn scan_quoted(&mut self, text: &str, frame: &ShellFrame, ch: char) {
        let rest = &text[self.i..];
        match frame {
            ShellFrame::Comment => {
                self.copy_char(ch);
                if ch == '\n' {
                    self.stack.pop();
                    self.start_heredoc_body();
                }
                self.in_word = false;
            }
            ShellFrame::Single => {
                self.copy_char(ch);
                if ch == '\'' {
                    self.stack.pop();
                }
                self.in_word = true;
            }
            ShellFrame::AnsiSingle => {
                if ch == '\\' && rest.len() > 1 {
                    let next = rest[1..].chars().next().unwrap();
                    self.copy_n(text, 1 + next.len_utf8());
                } else {
                    self.copy_char(ch);
                    if ch == '\'' {
                        self.stack.pop();
                    }
                }
                self.in_word = true;
            }
            ShellFrame::Double => {
                self.scan_double(text, ch);
                self.in_word = true;
            }
            ShellFrame::Heredoc { .. } => {
                self.copy_char(ch);
                if let Some(ShellFrame::Heredoc { at_line_start, .. }) = self.stack.last_mut() {
                    *at_line_start = ch == '\n';
                }
                self.in_word = ch != '\n';
            }
            ShellFrame::Backquote => {
                if ch == '\n' {
                    self.copy_char(ch);
                    self.start_heredoc_body();
                    self.in_word = false;
                    return;
                }
                self.scan_backquote(text, ch);
                self.in_word = true;
            }
            _ => unreachable!("scan_quoted on normal-like frame"),
        }
    }

    fn scan_double(&mut self, text: &str, ch: char) {
        let rest = &text[self.i..];
        if ch == '\\'
            && rest[1..]
                .chars()
                .next()
                .is_some_and(|n| matches!(n, '$' | '`' | '"' | '\\' | '\n'))
        {
            let next = rest[1..].chars().next().unwrap();
            self.copy_n(text, 1 + next.len_utf8());
        } else if ch == '"' {
            self.copy_char(ch);
            self.stack.pop();
        } else if ch == '`' {
            self.copy_char(ch);
            self.stack.push(ShellFrame::Backquote);
        } else if rest.starts_with("$((") {
            self.copy_n(text, 3);
            self.stack.push(ShellFrame::Arithmetic { terminator: "))" });
        } else if rest.starts_with("$(") {
            self.copy_n(text, 2);
            self.stack.push(ShellFrame::CommandSub { paren_depth: 0 });
        } else if rest.starts_with("${") {
            self.copy_n(text, 2);
            self.stack.push(ShellFrame::ParamExp { brace_depth: 0 });
        } else {
            self.copy_char(ch);
        }
    }

    fn scan_backquote(&mut self, text: &str, ch: char) {
        let rest = &text[self.i..];
        if ch == '\\'
            && rest[1..]
                .chars()
                .next()
                .is_some_and(|n| matches!(n, '$' | '`' | '\\'))
        {
            let next = rest[1..].chars().next().unwrap();
            self.copy_n(text, 1 + next.len_utf8());
        } else if ch == '`' {
            self.copy_char(ch);
            self.stack.pop();
        } else if ch == '\'' {
            self.copy_char(ch);
            self.stack.push(ShellFrame::Single);
        } else if ch == '"' {
            self.copy_char(ch);
            self.stack.push(ShellFrame::Double);
        } else if rest.starts_with("$((") {
            self.copy_n(text, 3);
            self.stack.push(ShellFrame::Arithmetic { terminator: "))" });
        } else if rest.starts_with("$(") {
            self.copy_n(text, 2);
            self.stack.push(ShellFrame::CommandSub { paren_depth: 0 });
        } else if rest.starts_with("${") {
            self.copy_n(text, 2);
            self.stack.push(ShellFrame::ParamExp { brace_depth: 0 });
        } else {
            self.copy_char(ch);
        }
    }

    /// Frame-closing / nesting tokens inside arithmetic,
    /// parameter-expansion and command-substitution frames.
    fn try_frame_prefix(&mut self, text: &str, frame: &ShellFrame, ch: char) -> bool {
        let rest = &text[self.i..];
        if let ShellFrame::Arithmetic { terminator } = frame
            && rest.starts_with(terminator)
        {
            self.copy_n(text, terminator.len());
            self.stack.pop();
            self.in_word = true;
            return true;
        }
        if let ShellFrame::ParamExp { brace_depth } = frame {
            if ch == '{' {
                self.copy_char(ch);
                if let Some(ShellFrame::ParamExp { brace_depth }) = self.stack.last_mut() {
                    *brace_depth += 1;
                }
                self.in_word = true;
                return true;
            }
            if ch == '}' {
                self.copy_char(ch);
                if *brace_depth > 0 {
                    if let Some(ShellFrame::ParamExp { brace_depth }) = self.stack.last_mut() {
                        *brace_depth -= 1;
                    }
                } else {
                    self.stack.pop();
                }
                self.in_word = true;
                return true;
            }
        }
        if let ShellFrame::CommandSub { paren_depth } = frame {
            if ch == '(' {
                self.copy_char(ch);
                if let Some(ShellFrame::CommandSub { paren_depth }) = self.stack.last_mut() {
                    *paren_depth += 1;
                }
                self.in_word = true;
                return true;
            }
            if ch == ')' {
                self.copy_char(ch);
                if *paren_depth > 0 {
                    if let Some(ShellFrame::CommandSub { paren_depth }) = self.stack.last_mut() {
                        *paren_depth -= 1;
                    }
                } else {
                    self.stack.pop();
                }
                self.in_word = true;
                return true;
            }
        }
        false
    }

    fn scan_normal_like(&mut self, text: &str, frame: &ShellFrame, ch: char) {
        if self.try_frame_prefix(text, frame, ch) {
            return;
        }
        let rest = &text[self.i..];
        if ch == '\\' && rest.len() > 1 {
            let next = rest[1..].chars().next().unwrap();
            self.copy_n(text, 1 + next.len_utf8());
            self.in_word = true;
        } else if ch == '\'' {
            self.copy_char(ch);
            self.stack.push(ShellFrame::Single);
            self.in_word = true;
        } else if ch == '"' {
            self.copy_char(ch);
            self.stack.push(ShellFrame::Double);
            self.in_word = true;
        } else if ch == '`' {
            self.copy_char(ch);
            self.stack.push(ShellFrame::Backquote);
            self.in_word = true;
        } else if rest.starts_with("$'") {
            self.copy_n(text, 2);
            self.stack.push(ShellFrame::AnsiSingle);
            self.in_word = true;
        } else if rest.starts_with("$\"") {
            self.copy_n(text, 2);
            self.stack.push(ShellFrame::Double);
            self.in_word = true;
        } else if rest.starts_with("$((") {
            self.copy_n(text, 3);
            self.stack.push(ShellFrame::Arithmetic { terminator: "))" });
            self.in_word = true;
        } else if rest.starts_with("$(") {
            self.copy_n(text, 2);
            self.stack.push(ShellFrame::CommandSub { paren_depth: 0 });
            self.in_word = true;
        } else if rest.starts_with("${") {
            self.copy_n(text, 2);
            self.stack.push(ShellFrame::ParamExp { brace_depth: 0 });
            self.in_word = true;
        } else if rest.starts_with("$[") {
            self.copy_n(text, 2);
            self.stack.push(ShellFrame::Arithmetic { terminator: "]" });
            self.in_word = true;
        } else if rest.starts_with("((")
            && !self.in_word
            && matches!(frame, ShellFrame::Normal | ShellFrame::CommandSub { .. })
        {
            self.copy_n(text, 2);
            self.stack.push(ShellFrame::Arithmetic { terminator: "))" });
            self.in_word = true;
        } else if rest.starts_with("<<")
            && matches!(frame, ShellFrame::Normal | ShellFrame::CommandSub { .. })
            && let Some((consumed, delimiter, quoted, strip_tabs)) = parse_heredoc_operator(rest)
        {
            self.copy_n(text, consumed);
            self.pending_heredocs
                .push_back((delimiter, quoted, strip_tabs));
            self.in_word = false;
        } else if ch == '#'
            && !self.in_word
            && matches!(frame, ShellFrame::Normal | ShellFrame::CommandSub { .. })
        {
            self.copy_char(ch);
            self.stack.push(ShellFrame::Comment);
            self.in_word = false;
        } else if ch == '\n' {
            self.copy_char(ch);
            if matches!(frame, ShellFrame::Normal | ShellFrame::CommandSub { .. }) {
                self.start_heredoc_body();
            }
            self.in_word = false;
        } else {
            self.copy_char(ch);
            self.in_word = !matches!(
                ch,
                ' ' | '\t' | '\r' | ';' | '|' | '&' | '(' | ')' | '<' | '>'
            );
        }
    }
}
