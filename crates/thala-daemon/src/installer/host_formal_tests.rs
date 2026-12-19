use super::*;
use clap::Parser;

#[test]
fn signoff_requires_exactly_one_valid_argument() {
    assert!(host::Cli::try_parse_from(["installer", "signoff"]).is_err());
    assert!(
        host::Cli::try_parse_from(["installer", "signoff", "--fixed-list-sha256", "INVALID"])
            .is_err()
    );
    assert!(host::Cli::try_parse_from(["installer", "signoff", "--start-unix", "0"]).is_ok());
}
