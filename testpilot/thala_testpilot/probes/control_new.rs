pub fn run(
    conn: &Connection,
    freeze: &MeasurementFreezeRecord,
    samples: &[ControlSampleRecord],
    trial: &[&UsageRecord],
    status: bool,
) -> Output {
    let mut views = Vec::new();
    let mut values = Vec::new();
    let rows = &freeze.envelope.per_harness;
    let totals = control_by_row(conn, freeze, samples)?;
    for (row, total) in rows.iter().zip(totals) {
        let units = total.used;
        let triple = if matches!(row.limit, EnvelopeLimitKind::WeeklyQuotaBasisPoints(_))
            && row.model.is_none()
        {
            claude_model_units(&freeze.envelope, row, trial, total.by_model)?
        } else {
            (units, 0, units)
        };
        values.push(triple);
        views.push(summary(row, triple.0, triple.1, triple.2));
    }
    let message = if status {
        format_status(&views, "none", control_usage(freeze, samples)?)
    } else {
        String::new()
    };
    Ok((values, message))
}
