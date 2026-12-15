//! Pure MCP server management: turning the Integrations › MCP form into the
//! `gentle-shell mcp add|remove` arguments and validating names against
//! Pi's `mcp.json` rules. No IO, no GPUI.

/// The command line the add form starts with for Supabase.
pub const SUPABASE_COMMAND: &str = "npx";
/// The package arguments the add form starts with for Supabase.
pub const SUPABASE_ARGS: &[&str] = &["-y", "@supabase/mcp-server-supabase@latest"];
/// The command the add form starts with for the Docker read-only preset.
pub const DOCKER_COMMAND: &str = "uvx";
/// The arguments the add form starts with for the Docker read-only preset.
pub const DOCKER_ARGS: &[&str] = &["--from", "mcp-server-docker-dboeckli", "mcp-server-docker"];
/// The Docker preset registers only the read-only tools by default.
pub const DOCKER_READ_ONLY_DEFAULT: bool = true;

fn command_line(command: &str, args: &[&str]) -> String {
    format!("{command} {}", args.join(" "))
}

/// The command line shown for the Supabase preset.
pub fn supabase_command_line() -> String {
    command_line(SUPABASE_COMMAND, SUPABASE_ARGS)
}

/// The command line shown for the Docker read-only preset.
pub fn docker_command_line() -> String {
    command_line(DOCKER_COMMAND, DOCKER_ARGS)
}

/// The Supabase preset's form data before the user edits it.
pub fn supabase_preset(
    name: &str,
    description: &str,
    access_token: &str,
    project_ref: &str,
    read_only: bool,
) -> ServerForm {
    let mut args: Vec<String> = SUPABASE_ARGS.iter().map(|arg| arg.to_string()).collect();
    let access_token = access_token.trim();
    if !access_token.is_empty() {
        args.push("--access-token".to_string());
        args.push(access_token.to_string());
    }
    let project_ref = project_ref.trim();
    if !project_ref.is_empty() {
        args.push("--project-ref".to_string());
        args.push(project_ref.to_string());
    }
    ServerForm {
        name: name.trim().to_string(),
        description: description.trim().to_string(),
        command: SUPABASE_COMMAND.to_string(),
        args,
        env: Vec::new(),
        read_only,
    }
}

/// The Docker read-only preset's form data before the user edits it.
pub fn docker_preset(name: &str, description: &str, read_only: bool) -> ServerForm {
    ServerForm {
        name: name.trim().to_string(),
        description: description.trim().to_string(),
        command: DOCKER_COMMAND.to_string(),
        args: DOCKER_ARGS.iter().map(|arg| arg.to_string()).collect(),
        env: Vec::new(),
        read_only,
    }
}

/// A server's typed form data.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerForm {
    pub name: String,
    pub description: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Adds `--read-only` to the server's own arguments (the presets' read-only
    /// switch).
    pub read_only: bool,
}

/// Why a server name is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameProblem {
    Empty,
    Whitespace,
    Duplicate,
}

/// Why an add command is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddProblem {
    Name(NameProblem),
    EmptyCommand,
    EmptyEnvKey,
}

/// A name as Pi's `mcp.json` keys accept it: non-empty, without spaces and
/// not already configured.
pub fn validate_name(name: &str, existing: &[String]) -> Result<(), NameProblem> {
    if name.trim().is_empty() {
        return Err(NameProblem::Empty);
    }
    if name.chars().any(char::is_whitespace) {
        return Err(NameProblem::Whitespace);
    }
    if existing.iter().any(|configured| configured == name) {
        return Err(NameProblem::Duplicate);
    }
    Ok(())
}

fn valid_name_shape(name: &str) -> Result<(), NameProblem> {
    if name.trim().is_empty() {
        return Err(NameProblem::Empty);
    }
    if name.chars().any(char::is_whitespace) {
        return Err(NameProblem::Whitespace);
    }
    Ok(())
}

/// The argv after `gentle-shell` for adding `form`; `existing` are the
/// configured server names.
pub fn add_argv(form: &ServerForm, existing: &[String]) -> Result<Vec<String>, AddProblem> {
    validate_name(&form.name, existing).map_err(AddProblem::Name)?;
    let command = form.command.trim();
    if command.is_empty() {
        return Err(AddProblem::EmptyCommand);
    }
    let mut argv = vec!["mcp".to_string(), "add".to_string(), form.name.clone()];
    for (key, value) in &form.env {
        let key = key.trim();
        if key.is_empty() {
            return Err(AddProblem::EmptyEnvKey);
        }
        argv.push("--env".to_string());
        argv.push(format!("{key}={value}"));
    }
    let description = form.description.trim();
    if !description.is_empty() {
        argv.push("--description".to_string());
        argv.push(description.to_string());
    }
    argv.push("--".to_string());
    argv.push(command.to_string());
    argv.extend(form.args.iter().cloned());
    if form.read_only && !form.args.iter().any(|arg| arg == "--read-only") {
        argv.push("--read-only".to_string());
    }
    Ok(argv)
}

/// The argv after `gentle-shell` for removing `name`.
pub fn remove_argv(name: &str) -> Result<Vec<String>, NameProblem> {
    valid_name_shape(name)?;
    Ok(vec![
        "mcp".to_string(),
        "remove".to_string(),
        name.to_string(),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_validation_follows_mcp_json_rules() {
        let none: Vec<String> = Vec::new();
        assert_eq!(validate_name("", &none), Err(NameProblem::Empty));
        assert_eq!(validate_name("   ", &none), Err(NameProblem::Empty));
        assert_eq!(
            validate_name("my server", &none),
            Err(NameProblem::Whitespace)
        );
        assert_eq!(
            validate_name("my\tserver", &none),
            Err(NameProblem::Whitespace)
        );
        assert_eq!(validate_name("supabase", &none), Ok(()));

        let existing = vec!["supabase".to_string(), "maestro".to_string()];
        assert_eq!(
            validate_name("supabase", &existing),
            Err(NameProblem::Duplicate)
        );
        assert_eq!(validate_name("github", &existing), Ok(()));
    }

    #[test]
    fn add_argv_for_custom_server_keeps_env_description_and_command() {
        let form = ServerForm {
            name: "docker-demo".into(),
            description: "Docker demo server".into(),
            command: "docker".into(),
            args: vec!["run".into(), "-i".into(), "--rm".into(), "mcp/demo".into()],
            env: vec![("TOKEN".into(), "abc".into()), ("EMPTY".into(), "".into())],
            read_only: false,
        };
        assert_eq!(
            add_argv(&form, &[]),
            Ok(vec![
                "mcp".into(),
                "add".into(),
                "docker-demo".into(),
                "--env".into(),
                "TOKEN=abc".into(),
                "--env".into(),
                "EMPTY=".into(),
                "--description".into(),
                "Docker demo server".into(),
                "--".into(),
                "docker".into(),
                "run".into(),
                "-i".into(),
                "--rm".into(),
                "mcp/demo".into(),
            ])
        );
    }

    #[test]
    fn add_argv_for_supabase_preset_maps_options_and_read_only() {
        let form = ServerForm {
            name: "supabase".into(),
            description: "Supabase tools".into(),
            command: "npx".into(),
            args: vec![
                "-y".into(),
                "@supabase/mcp-server-supabase@latest".into(),
                "--access-token".into(),
                "sbp_secret".into(),
                "--project-ref".into(),
                "abc123".into(),
            ],
            env: Vec::new(),
            read_only: true,
        };
        assert_eq!(
            add_argv(&form, &[]),
            Ok(vec![
                "mcp".into(),
                "add".into(),
                "supabase".into(),
                "--description".into(),
                "Supabase tools".into(),
                "--".into(),
                "npx".into(),
                "-y".into(),
                "@supabase/mcp-server-supabase@latest".into(),
                "--access-token".into(),
                "sbp_secret".into(),
                "--project-ref".into(),
                "abc123".into(),
                "--read-only".into(),
            ])
        );
    }

    #[test]
    fn add_argv_omits_empty_description_and_does_not_duplicate_read_only() {
        let form = ServerForm {
            name: "supabase".into(),
            description: "  ".into(),
            command: "npx".into(),
            args: vec![
                "-y".into(),
                "@supabase/mcp-server-supabase@latest".into(),
                "--read-only".into(),
            ],
            env: Vec::new(),
            read_only: true,
        };
        assert_eq!(
            add_argv(&form, &[]),
            Ok(vec![
                "mcp".into(),
                "add".into(),
                "supabase".into(),
                "--".into(),
                "npx".into(),
                "-y".into(),
                "@supabase/mcp-server-supabase@latest".into(),
                "--read-only".into(),
            ])
        );
    }

    #[test]
    fn add_argv_refuses_duplicates_empty_commands_and_bad_env() {
        let valid = ServerForm {
            name: "supabase".into(),
            description: String::new(),
            command: "npx".into(),
            args: vec!["-y".into(), "@supabase/mcp-server-supabase@latest".into()],
            env: Vec::new(),
            read_only: false,
        };
        let existing = vec!["supabase".to_string()];
        assert_eq!(
            add_argv(&valid, &existing),
            Err(AddProblem::Name(NameProblem::Duplicate))
        );

        let empty_command = ServerForm {
            command: "   ".into(),
            ..valid.clone()
        };
        assert_eq!(add_argv(&empty_command, &[]), Err(AddProblem::EmptyCommand));

        let bad_env = ServerForm {
            env: vec![("  ".into(), "value".into())],
            ..valid
        };
        assert_eq!(add_argv(&bad_env, &[]), Err(AddProblem::EmptyEnvKey));
    }

    #[test]
    fn supabase_preset_builds_the_command_line_and_argv() {
        assert_eq!(
            supabase_command_line(),
            "npx -y @supabase/mcp-server-supabase@latest"
        );
        let form = supabase_preset("supabase", " Supabase tools ", "sbp_secret", "abc123", true);
        assert_eq!(form.command, "npx");
        assert_eq!(
            add_argv(&form, &[]),
            Ok(vec![
                "mcp".into(),
                "add".into(),
                "supabase".into(),
                "--description".into(),
                "Supabase tools".into(),
                "--".into(),
                "npx".into(),
                "-y".into(),
                "@supabase/mcp-server-supabase@latest".into(),
                "--access-token".into(),
                "sbp_secret".into(),
                "--project-ref".into(),
                "abc123".into(),
                "--read-only".into(),
            ])
        );
        let bare = supabase_preset("supabase", "", "  ", "", false);
        assert_eq!(
            add_argv(&bare, &[]),
            Ok(vec![
                "mcp".into(),
                "add".into(),
                "supabase".into(),
                "--".into(),
                "npx".into(),
                "-y".into(),
                "@supabase/mcp-server-supabase@latest".into(),
            ])
        );
    }

    #[test]
    fn docker_preset_defaults_to_read_only_and_builds_argv() {
        assert_eq!(
            docker_command_line(),
            "uvx --from mcp-server-docker-dboeckli mcp-server-docker"
        );
        let form = docker_preset("docker", "Docker read-only", DOCKER_READ_ONLY_DEFAULT);
        assert_eq!(form.command, "uvx");
        assert_eq!(
            form.args,
            vec!["--from", "mcp-server-docker-dboeckli", "mcp-server-docker"]
        );
        assert!(form.read_only);
        assert_eq!(
            add_argv(&form, &[]),
            Ok(vec![
                "mcp".into(),
                "add".into(),
                "docker".into(),
                "--description".into(),
                "Docker read-only".into(),
                "--".into(),
                "uvx".into(),
                "--from".into(),
                "mcp-server-docker-dboeckli".into(),
                "mcp-server-docker".into(),
                "--read-only".into(),
            ])
        );
    }

    #[test]
    fn docker_preset_can_opt_out_of_read_only() {
        let form = docker_preset("docker", "", false);
        assert!(!form.read_only);
        assert_eq!(
            add_argv(&form, &[]),
            Ok(vec![
                "mcp".into(),
                "add".into(),
                "docker".into(),
                "--".into(),
                "uvx".into(),
                "--from".into(),
                "mcp-server-docker-dboeckli".into(),
                "mcp-server-docker".into(),
            ])
        );
    }

    #[test]
    fn remove_argv_names_the_server_and_validates_the_name() {
        assert_eq!(
            remove_argv("supabase"),
            Ok(vec!["mcp".into(), "remove".into(), "supabase".into()])
        );
        assert_eq!(remove_argv(""), Err(NameProblem::Empty));
        assert_eq!(remove_argv("bad name"), Err(NameProblem::Whitespace));
    }
}
