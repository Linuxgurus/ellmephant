use super::*;

pub async fn short_term_report(
    server: Server,
    caller: crate::identity::Caller,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let days = params
        .parse_as::<i64>("days")
        .map_err(|msg| ApiError::bad(json, msg))?
        .unwrap_or(store::short_term_report::DEFAULT_REPORT_DAYS)
        .clamp(1, store::short_term_report::MAX_REPORT_DAYS);
    let sample_limit = params
        .parse_as::<usize>("sample_limit")
        .map_err(|msg| ApiError::bad(json, msg))?
        .unwrap_or(store::short_term_report::DEFAULT_SAMPLE_LIMIT)
        .clamp(1, store::short_term_report::MAX_SAMPLE_LIMIT);
    let reader = reader_from(&caller);
    let out = server
        .with_read("short_term_report", reader, move |s| {
            s.short_term_report(days, sample_limit)
        })
        .await
        .map_err(|e| ApiError::store(json, e))?;
    present(
        StatusCode::OK,
        json,
        &report(
            out,
            |out| json_ok(serde_json::to_value(out).unwrap_or_default()),
            |out| {
                let mut text = format!(
                    "short-term weekly read — last {} day(s) ({} .. {})\n",
                    out.window.days, out.window.since, out.window.until
                );
                text.push_str(&format!(
                    "  discarded: {}  relearned rows: {}  relearn matches: {}\n",
                    out.discard.count, out.discard.relearned_rows, out.discard.total_relearned
                ));
                text.push_str(&format!(
                    "  refusals: {} (over cap {}, accepted {})\n",
                    out.refusals.count, out.refusals.over_cap_count, out.refusals.accepted_count
                ));
                text.push_str(&format!(
                    "  latency: filed {}  p50 {}s  p90 {}s\n",
                    out.latency.filed_count,
                    out.latency
                        .p50_seconds
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "n/a".to_string()),
                    out.latency
                        .p90_seconds
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "n/a".to_string())
                ));
                text.push_str(&format!(
                    "  queue: pending {}  grouped {}  discarded {}\n",
                    out.queue.pending, out.queue.grouped, out.queue.discarded
                ));
                text
            },
        ),
    )
}
