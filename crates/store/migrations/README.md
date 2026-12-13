# Database migrations

Each backend keeps its SQL in one `migrations.sql` file. The gateway reads
each section as a separate SQLx migration, keeping the original version,
description, transaction mode, and checksum. SQLite applies its migrations
on open, and `fastllm migrate-db` applies PostgreSQL or MySQL migrations.

Append a new section with a higher version. Add a blank line before a
header such as `-- fastllm-migration: 0078_description.sql`, then put the
new SQL immediately below the header. If it must run outside a transaction,
put `-- no-transaction` on the first line of that section's SQL. Keep the SQL
and whitespace of existing sections intact. SQLx hashes each section's
original bytes, including trailing newlines.
