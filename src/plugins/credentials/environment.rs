use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::{Path, PathBuf},
};

#[cfg(unix)]
use std::ffi::CStr;

use zeroize::Zeroizing;

use crate::plugins::mcp::LaunchTemplate;

use super::{
    extension::{equivalent_name, reserved_target, CredentialDescriptor},
    vault::{encode_account_component, CredentialIdentity, CredentialVault},
};

const SYSTEM_EXECUTABLE_DIRECTORIES: [&str; 6] = [
    "/usr/local/bin",
    "/opt/homebrew/bin",
    "/usr/bin",
    "/bin",
    "/usr/sbin",
    "/sbin",
];

pub struct LaunchEnvironment {
    variables: BTreeMap<String, Zeroizing<String>>,
    sensitive: Vec<Zeroizing<String>>,
    private_directories: Vec<PathBuf>,
    executable_search_directories: Vec<PathBuf>,
}

impl LaunchEnvironment {
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.variables
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.variables.get(name).map(|value| value.as_str())
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.variables.keys().map(String::as_str)
    }

    pub fn private_directories(&self) -> &[PathBuf] {
        &self.private_directories
    }

    pub(crate) fn executable_search_directories(&self) -> &[PathBuf] {
        &self.executable_search_directories
    }

    pub fn sensitive_values(&self) -> impl Iterator<Item = &str> {
        self.sensitive.iter().map(|value| value.as_str())
    }
}

impl fmt::Debug for LaunchEnvironment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LaunchEnvironment")
            .field("variable_names", &self.variables.keys().collect::<Vec<_>>())
            .field("private_directories", &self.private_directories)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentError {
    pub code: String,
    pub target: Option<String>,
    pub message: String,
}

impl fmt::Display for EnvironmentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for EnvironmentError {}

pub fn build_launch_environment(
    template: &LaunchTemplate,
    installation_id: &str,
    server_id: &str,
    credentials: &[CredentialDescriptor],
    vault: &dyn CredentialVault,
) -> Result<LaunchEnvironment, EnvironmentError> {
    let account_home = account_home_directory();
    build_launch_environment_for_account(
        template,
        installation_id,
        server_id,
        credentials,
        vault,
        account_home.as_deref(),
    )
}

pub(crate) fn build_launch_environment_for_account(
    template: &LaunchTemplate,
    installation_id: &str,
    server_id: &str,
    credentials: &[CredentialDescriptor],
    vault: &dyn CredentialVault,
    account_home: Option<&Path>,
) -> Result<LaunchEnvironment, EnvironmentError> {
    let server_root = template
        .plugin_data
        .join("servers")
        .join(encode_account_component(server_id));
    let private_directories = vec![
        server_root.clone(),
        server_root.join("home"),
        server_root.join("tmp"),
        server_root.join("config"),
        server_root.join("cache"),
        server_root.join("data"),
    ];
    let executable_search_directories = executable_search_directories(account_home);
    let bootstrap_path = join_search_path(&executable_search_directories)?;
    let mut variables = BTreeMap::new();
    insert(&mut variables, "PATH", &bootstrap_path);
    insert(&mut variables, "LANG", "en_US.UTF-8");
    insert(&mut variables, "LC_ALL", "en_US.UTF-8");
    insert_path(&mut variables, "HOME", &private_directories[1])?;
    insert_path(&mut variables, "TMPDIR", &private_directories[2])?;
    insert_path(&mut variables, "XDG_CONFIG_HOME", &private_directories[3])?;
    insert_path(&mut variables, "XDG_CACHE_HOME", &private_directories[4])?;
    insert_path(&mut variables, "XDG_DATA_HOME", &private_directories[5])?;

    for (name, value) in &template.env {
        if crate::plugins::mcp::reserved_environment_name(name) {
            return Err(error(
                "environment.visible.reserved",
                Some(name),
                "visible environment targets a reserved variable",
            ));
        }
        if value.contains('\0') {
            return Err(error(
                "environment.visible.nul",
                Some(name),
                "visible environment value contains NUL",
            ));
        }
        variables.insert(name.clone(), Zeroizing::new(value.clone()));
    }

    let mut sensitive = Vec::new();
    let visible_names: BTreeSet<String> = template
        .env
        .keys()
        .map(|name| equivalent_name(name))
        .collect();
    let mut credential_targets = BTreeSet::new();
    for descriptor in credentials
        .iter()
        .filter(|descriptor| descriptor.server_id == server_id)
    {
        if descriptor.target_header.is_some() {
            return Err(error(
                "environment.credential.transport",
                None,
                "HTTP credentials cannot be delivered to a local process",
            ));
        }
        if reserved_target(&descriptor.target_env) {
            return Err(error(
                "environment.credential.reserved",
                Some(&descriptor.target_env),
                "credential targets a reserved plugin variable",
            ));
        }
        let equivalent = equivalent_name(&descriptor.target_env);
        if visible_names.contains(&equivalent) || !credential_targets.insert(equivalent) {
            return Err(error(
                "environment.credential.collision",
                Some(&descriptor.target_env),
                "credential target collides with visible env or another credential",
            ));
        }
        let identity = CredentialIdentity::new(
            installation_id,
            server_id,
            descriptor.credential_id.as_str(),
        )
        .map_err(|vault_error| EnvironmentError {
            code: "environment.credential.identity".to_string(),
            target: Some(descriptor.target_env.clone()),
            message: vault_error.message,
        })?;
        let value = vault.read_for_launch(&identity).map_err(|_| {
            error(
                "environment.credential.unreadable",
                Some(&descriptor.target_env),
                "credential cannot be read from secure storage",
            )
        })?;
        let Some(value) = value else {
            if descriptor.required {
                return Err(error(
                    "environment.credential.missing",
                    Some(&descriptor.target_env),
                    "required credential is not configured",
                ));
            }
            continue;
        };
        if value.is_empty() {
            return Err(error(
                "environment.credential.empty",
                Some(&descriptor.target_env),
                "configured credential is empty",
            ));
        }
        let value = String::from_utf8(value.to_vec()).map_err(|_| {
            error(
                "environment.credential.encoding",
                Some(&descriptor.target_env),
                "configured credential is not UTF-8",
            )
        })?;
        if value.contains('\0') {
            return Err(error(
                "environment.credential.nul",
                Some(&descriptor.target_env),
                "configured credential contains NUL",
            ));
        }
        sensitive.push(Zeroizing::new(value.clone()));
        variables.insert(descriptor.target_env.clone(), Zeroizing::new(value));
    }

    insert_path(&mut variables, "PLUGIN_ROOT", &template.plugin_root)?;
    insert_path(&mut variables, "PLUGIN_DATA", &template.plugin_data)?;
    for path in [&template.plugin_root, &template.plugin_data] {
        if let Some(text) = path.to_str() {
            if text.chars().count() >= 4 {
                sensitive.push(Zeroizing::new(text.to_string()));
            }
        }
    }
    Ok(LaunchEnvironment {
        variables,
        sensitive,
        private_directories,
        executable_search_directories,
    })
}

fn executable_search_directories(account_home: Option<&Path>) -> Vec<PathBuf> {
    let mut directories = SYSTEM_EXECUTABLE_DIRECTORIES
        .iter()
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    if let Some(home) = account_home {
        let local = home.join(".local/bin");
        if !directories.contains(&local) {
            directories.push(local);
        }
    }
    directories
}

fn join_search_path(directories: &[PathBuf]) -> Result<String, EnvironmentError> {
    let joined = std::env::join_paths(directories).map_err(|_| {
        error(
            "environment.path.encoding",
            Some("PATH"),
            "executable search path is not representable",
        )
    })?;
    joined.into_string().map_err(|_| {
        error(
            "environment.path.encoding",
            Some("PATH"),
            "executable search path is not UTF-8",
        )
    })
}

#[cfg(unix)]
fn account_home_directory() -> Option<PathBuf> {
    use std::{mem::MaybeUninit, os::unix::ffi::OsStrExt, ptr};

    // SAFETY: getpwuid_r writes one passwd value and pointers into `buffer`.
    // Both allocations stay alive until pw_dir is copied into an owned path.
    unsafe {
        let requested = libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX);
        let buffer_len = if requested > 0 {
            usize::try_from(requested).ok()?.max(1024)
        } else {
            16 * 1024
        };
        let mut buffer = vec![0_u8; buffer_len];
        let mut password = MaybeUninit::<libc::passwd>::uninit();
        let mut result = ptr::null_mut();
        let status = libc::getpwuid_r(
            libc::geteuid(),
            password.as_mut_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        );
        if status != 0 || result.is_null() {
            return None;
        }
        let password = password.assume_init();
        if password.pw_dir.is_null() {
            return None;
        }
        let bytes = CStr::from_ptr(password.pw_dir).to_bytes();
        (!bytes.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
    }
}

#[cfg(not(unix))]
fn account_home_directory() -> Option<PathBuf> {
    None
}

fn insert(variables: &mut BTreeMap<String, Zeroizing<String>>, name: &str, value: &str) {
    variables.insert(name.to_string(), Zeroizing::new(value.to_string()));
}

fn insert_path(
    variables: &mut BTreeMap<String, Zeroizing<String>>,
    name: &str,
    value: &Path,
) -> Result<(), EnvironmentError> {
    let Some(value) = value.to_str() else {
        return Err(error(
            "environment.path.encoding",
            Some(name),
            "launch path is not UTF-8",
        ));
    };
    insert(variables, name, value);
    Ok(())
}

fn error(code: &str, target: Option<&str>, message: &str) -> EnvironmentError {
    EnvironmentError {
        code: code.to_string(),
        target: target.map(str::to_string),
        message: message.to_string(),
    }
}
