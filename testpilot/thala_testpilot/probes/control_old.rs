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
    {
        let expanded = expand_control_reviews(freeze, samples)?;
        validate_control_samples(rows, &expanded)?;
        let estimated = estimate_control_samples(conn, freeze, &expanded)?;
        for row in rows {
            let units = control_used_for(row, &estimated)?;
            let triple = if matches!(row.limit, EnvelopeLimitKind::WeeklyQuotaBasisPoints(_))
                && row.model.is_none()
            {
                claude_model_units(&freeze.envelope, row, trial, &estimated)?
            } else {
                (units, 0, units)
            };
            values.push(triple);
            views.push(summary(row, triple.0, triple.1, triple.2));
        }
    }
    let message = if status {
        format_status(&views, "none", &expand_control_reviews(freeze, samples)?)?
    } else {
        String::new()
    };
    Ok((values, message))
}
