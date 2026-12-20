-- The official PostgreSQL entrypoint runs this once on a fresh data volume.
-- The application owns only its database. It never uses the cluster admin.
\getenv app_password LIBERTY_PG_PASSWORD
CREATE ROLE liberty LOGIN PASSWORD :'app_password';
CREATE DATABASE liberty OWNER liberty;
