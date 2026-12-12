//! Plane 1 `TurnCompiler` & Just-in-Time `SecretBroker`: compiles self-contained
//! [`vesper_proto::runner_node::PreparedTurnSpec`] payloads so compute nodes
//! execute turns without `PgPool` or `SECRETS_KEY`.
