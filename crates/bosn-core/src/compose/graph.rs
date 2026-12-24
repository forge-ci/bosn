//! The service dependency graph: cycle refusal and deterministic start order.

use super::*;

/// Every service after all of its dependencies; ties break by service name.
pub(crate) fn start_order(
    services: &BTreeMap<String, ServiceSpec>,
) -> Result<Vec<String>, ComposeError> {
    let mut order = Vec::with_capacity(services.len());
    let mut settled = BTreeSet::new();
    for root in services.keys() {
        visit(root, services, &mut settled, &mut order)?;
    }
    Ok(order)
}

/// Depth-first with an explicit stack, so a long chain cannot exhaust the thread's.
fn visit(
    root: &str,
    services: &BTreeMap<String, ServiceSpec>,
    settled: &mut BTreeSet<String>,
    order: &mut Vec<String>,
) -> Result<(), ComposeError> {
    let mut trail: Vec<&str> = vec![root];
    while let Some(&current) = trail.last() {
        let next = services.get(current).and_then(|service| {
            service
                .depends_on
                .keys()
                .find(|dependency| !settled.contains(*dependency))
        });
        match next {
            Some(dependency) => {
                if let Some(start) = trail.iter().position(|seen| seen == dependency) {
                    return Err(cycle(&trail[start..]));
                }
                trail.push(dependency);
            }
            None => {
                trail.pop();
                if settled.insert(current.to_owned()) {
                    order.push(current.to_owned());
                }
            }
        }
    }
    Ok(())
}

fn cycle(members: &[&str]) -> ComposeError {
    let first = members[0];
    ComposeError::new(
        ComposeErrorCode::InvalidValue,
        format!("services.{first}.depends_on"),
        format!("dependency cycle: {} -> {first}", members.join(" -> ")),
        "remove one dependency so that every service can start after its dependencies",
    )
}
