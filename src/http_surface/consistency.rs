use super::*;

pub async fn diff(
    server: Server,
    caller: crate::identity::Caller,
    Path(key): Path<String>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Response> {
    let params = Params::parse(raw.as_deref());
    let json = params.json();
    let n = match params.parse_as::<usize>("n") {
        Ok(v) => v.unwrap_or(5).clamp(1, 50),
        Err(msg) => return Err(ApiError::bad(json, msg)),
    };
    let lookup = crate::names::Key::new(&key).map_err(|e| ApiError::store(json, e))?;
    let reader = reader_from(&caller);
    match server
        .with_read("memory_diff", reader, move |s| {
            s.state_vs_record(&lookup, n)
        })
        .await
    {
        Ok(view) => present(
            StatusCode::OK,
            json,
            &report(
                view,
                |view| json_ok(serde_json::to_value(view).unwrap_or_default()),
                |view| {
                    format!(
                        "{} — current v{} beside {} version(s)",
                        view.key,
                        view.current.version,
                        view.versions.len()
                    )
                },
            ),
        ),
        Err(e) => Err(ApiError::store(json, e)),
    }
}
