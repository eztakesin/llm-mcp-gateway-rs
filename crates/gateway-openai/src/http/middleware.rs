use axum::{
    extract::Request,
    http::{HeaderName, HeaderValue},
    middleware::Next,
    response::Response,
};

pub async fn private_network_access(request: Request, next: Next) -> Response {
    let wants = request
        .headers()
        .get("access-control-request-private-network")
        .and_then(|v| v.to_str().ok())
        .map(|s| s == "true")
        .unwrap_or(false);

    let mut response = next.run(request).await;

    if wants {
        response.headers_mut().insert(
            HeaderName::from_static("access-control-allow-private-network"),
            HeaderValue::from_static("true"),
        );
    }

    response
}
