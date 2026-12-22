//! Release checks for portable Prebind contracts. This is not a runtime negotiation check.

use std::io;

use semver::Version;

use super::{
    compare::{self, Impact},
    invalid, Artifact, Change,
};

/// Validate both artifacts and enforce the package and wire version policy.
///
/// Build metadata does not affect precedence. An additive change needs a higher
/// minor or major. Breaking a contract needs both a higher package major and a
/// higher wire major. A service or generated trait rename starts a new identity.
pub fn check(old: &Artifact, new: &Artifact) -> io::Result<Vec<Change>> {
    let changes = compare::changes(old, new)?;
    let previous = Version::parse(&old.package_version).map_err(io::Error::other)?;
    let next = Version::parse(&new.package_version).map_err(io::Error::other)?;
    let order = next.cmp_precedence(&previous);
    let prefix = || {
        format!(
            "{}: package {} -> {}, wire {} -> {}",
            old.name, previous, next, old.version, new.version
        )
    };
    let reject = |reason: &str| invalid(format!("{}: {reason}", prefix()));
    if old.name != new.name || old.api != new.api {
        return Err(reject(&format!(
            "identity rename to {}/{} is not a release of {}/{}",
            new.name, new.api, old.name, old.api
        )));
    }
    if order.is_lt() || new.version < old.version {
        return Err(reject("package or wire downgrade is not allowed"));
    }
    if let Some((impact, change)) = changes.iter().max_by_key(|(impact, _)| *impact) {
        match impact {
            Impact::Metadata => {}
            Impact::Additive if (next.major, next.minor) <= (previous.major, previous.minor) => {
                return Err(reject(&format!(
                    "{} requires a minor or major package increase",
                    change.description
                )));
            }
            Impact::Breaking if next.major <= previous.major || new.version <= old.version => {
                return Err(reject(&format!(
                    "{} requires both a package major and a wire major increase",
                    change.description
                )));
            }
            _ => {}
        }
    }
    Ok(changes.into_iter().map(|(_, change)| change).collect())
}
