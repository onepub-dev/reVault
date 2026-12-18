use super::*;
use std::{
    io::Write,
    process::{Command, Stdio},
};
pub(super) const NAME: &str = "TPM 2.0 (systemd user credential)";
pub(super) fn run(
    name: &str,
    data: &[u8],
    create: bool,
    system: bool,
) -> Result<Zeroizing<Vec<u8>>> {
    // Never pass cleartext on the command line or inherit Vault credentials.
    let mut cmd = Command::new("/usr/bin/systemd-creds");
    cmd.env_clear();
    if !system {
        cmd.arg("--user");
    }
    cmd.arg("--newline=no").arg(format!("--name={name}"));
    if create {
        cmd.args(["--with-key=host+tpm2", "--tpm2-pcrs=7", "encrypt"]);
    } else {
        cmd.arg("decrypt");
    }
    let mut process = cmd
        .args(["-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| {
            Error::Parse("machine Vault requires /usr/bin/systemd-creds with TPM support")
        })?;
    let written = process.stdin.take().ok_or(INVALID)?.write_all(data);
    let output = process.wait_with_output()?;
    let value = Zeroizing::new(output.stdout);
    if !output.status.success() || written.is_err() {
        return Err(Error::Parse(
            "machine credential unavailable. Check TPM 2.0, systemd-creds scope and service account access",
        ));
    }
    Ok(value)
}
pub(super) fn seal(name: &str, data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    run(name, data, true, false)
}
pub(super) fn unseal(name: &str, data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    run(name, data, false, false)
}
