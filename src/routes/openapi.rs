use utoipa::{
    Modify, OpenApi,
    openapi::security::{ApiKey, ApiKeyValue, HttpAuthScheme, HttpBuilder, SecurityScheme},
};

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Pannier",
        version = "1.0.0",
        description = "Order dispatch and live tracking.\n\n\
            Every error uses one body: `{\"error\":{\"type\",\"code\",\"message\",\"details\"?,\"request_id\"}}`. \
            Branch on `code`.\n\n\
            Amounts are plain numbers with at most two decimals. The `total` you read is the `amount` the payment webhook must carry.",
    ),
    modifiers(&Security),
    tags(
        (name = "auth", description = "Accounts and access tokens"),
        (name = "orders", description = "Placing orders and moving them through their lifecycle"),
        (name = "tracking", description = "Live order tracking over Server-Sent Events"),
        (name = "riders", description = "Locations and delivery offers"),
        (name = "payments", description = "Signed payment provider webhook"),
        (name = "support", description = "AI support grounded in live order data"),
        (name = "admin", description = "Operations"),
        (name = "eval", description = "Test actors, mounted only when `eval.enabled` is set"),
        (name = "health", description = "Liveness and readiness"),
    )
)]
pub struct ApiDoc;

struct Security;

impl Modify for Security {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_default();
        components.add_security_scheme(
            "bearer",
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .bearer_format("JWT")
                    .build(),
            ),
        );
        components.add_security_scheme(
            "query_token",
            SecurityScheme::ApiKey(ApiKey::Query(ApiKeyValue::new("token"))),
        );
    }
}
