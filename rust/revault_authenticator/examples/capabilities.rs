fn main() -> revault_authenticator::Result<()> {
    println!(
        "User verification available: {}",
        revault_authenticator::capabilities()?
    );
    Ok(())
}
