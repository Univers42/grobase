# Column type contract

A lexicon is an embedded JSON file per engine mapping an upper-case type key to its family,
modifiers, parameter rules, and fixed range (`type_lexicon.rs:28-64`). The router resolves each
column's declared type against it and attaches an optional `contract` to `ColumnSchema` in the
`POST /v1/schema` response (`schema.rs:83-84,98-103`). The frontend uses `contract` to pick an
editor and a cap; it never changes what the engine stores. Where the research repository's
design notes and the code disagree (`max_bytes` is live in `type_contract.rs:31`, the notes
still call it deferred), the code wins.

## Contract fields

Defined in `src/data-plane-router/crates/data-plane-core/src/type_contract.rs:22-49` and
populated by `contract_of`
(`src/data-plane-router/crates/data-plane-core/src/type_lexicon.rs:105-129`)
plus each engine adapter:

| Field | Meaning | When absent |
| --- | --- | --- |
| `family` | Canonical `Family` wire name | Never absent (defaults to `unknown`) |
| `modifiers` | Canonical modifier names | Empty (omitted on wire) |
| `affinity` | SQLite storage affinity (`integer`, `real`, `text`, `blob`, `numeric`) | All engines except SQLite (`sqlite/contract.rs:73`) |
| `max_chars` | Declared character cap | No `max_chars` param or unparseable arg |
| `max_bytes` | Stored byte cap | Not a byte-capped type or `octets <= 0` |
| `precision` | Declared numeric precision | No `precision` param or unparseable arg |
| `scale` | Declared numeric scale | No `scale` param or unparseable arg |
| `min` | Fixed minimum value as decimal string | Type has no fixed lower bound |
| `max` | Fixed maximum value as decimal string | Type has no fixed upper bound |
| `enforced` | Engine rejects values over `max_chars`/`max_bytes`/`precision`/`scale` on this connection | `false` (omitted on wire) |
| `loose` | Engine stores any value kind in the column (non-`STRICT` SQLite table) | `false` (omitted on wire) |
| `auto` | Engine assigns value when omitted: `rowid` (SQLite), `identity` (PostgreSQL/CockroachDB `BY DEFAULT`/`nextval`/`unique_rowid()`, MySQL/MariaDB/TiDB `AUTO_INCREMENT`), `identity_always` (PostgreSQL/CockroachDB `ALWAYS`, SQL Server `IDENTITY`) | `None` (omitted on wire) |

Wire example from `nvarchar_wire_json`
(`src/data-plane-router/crates/data-plane-pool/src/mssql/contract_tests.rs:237,242`):

```json
{"family":"text","modifiers":["large","national"],"max_bytes":80,"enforced":true}
{"family":"text","modifiers":["large","national"],"max_bytes":80}
```

## Families and modifiers

Defined in `src/data-plane-router/crates/data-plane-core/src/type_family.rs:8-40`:

- `text`: character strings (`text`, `varchar`, `char`, `clob`)
- `integer`: whole numbers (`int`, `bigint`, `smallint`, `tinyint`)
- `float`: binary floating-point numbers (`real`, `double precision`, `float`)
- `decimal`: exact fixed-point or arbitrary-precision decimals (`decimal`, `numeric`)
- `money`: currency values with fixed scale (`money`, `smallmoney`)
- `boolean`: logical true/false values (`boolean`, `bit`, MySQL `tinyint(1)`)
- `date`: calendar date without time (`date`)
- `time`: time of day without date (`time`)
- `datetime`: date and time without time zone (`datetime`, `timestamp`)
- `datetime_tz`: date and time with time zone or UTC offset (`timestamptz`, `datetimeoffset`)
- `year`: calendar year value (`year`)
- `interval`: time span or duration (`interval`)
- `json`: JSON document (`json`, `jsonb`)
- `xml`: XML document (`xml`)
- `uuid`: 128-bit universally unique identifier (`uuid`, `uniqueidentifier`)
- `objectid`: BSON ObjectId (defined in `type_family.rs:24`; no shipped lexicon uses it)
- `enum`: single value from a fixed label list (`enum`)
- `set`: subset of values from a fixed label list (`set`)
- `array`: ordered list of elements (`array`)
- `binary`: raw byte sequence (`bytea`, `binary`, `varbinary`, `blob`)
- `bits`: bit string (`bit`, `varbit`)
- `geometry`: spatial or geographic value (`geometry`, `geography`, `point`)
- `network`: IP address or CIDR block (`inet`, `cidr`, `macaddr`, `inet4`, `inet6`)
- `range`: value interval type (`int4range`, `daterange`, `tstzrange`)
- `text_search`: full-text search document or query (`tsvector`, `tsquery`)
- `vector`: numeric embedding vector (`vector`)
- `composite`: structured row or record type (defined in `type_family.rs:35`)
- `collection`: key-value collection type (defined in `type_family.rs:36`)
- `unknown`: catch-all when no lexicon entry matches or type is untyped

Modifiers (`src/data-plane-router/crates/data-plane-core/src/type_family.rs:156-163`):

- `unsigned`: non-negative numeric range starting at zero
- `fixed_length`: padded or fixed-width storage (`char`, `nchar`, `binary`)
- `large`: the type can hold large objects (`text`, `blob`, SQL Server `varchar(max)`). The
  lexicon is keyed by the bare type name, so a sized SQL Server `varchar(40)` carries it too
  (`data-plane-pool/src/mssql/contract_tests.rs:137`); read the cap, not this flag, for size.
- `national`: national/Unicode character set (`nchar`, `nvarchar`, `ntext`)
- `with_time_zone`: carries time zone or offset (`timestamptz`, `timetz`)
- `approximate`: binary floating-point approximation (`float`, `real`, `double`)

Note: the research file format lists extra research-only modifiers and parameter meanings; the wire
contract only emits the six modifiers above (`type_family.rs:156-163`) and only applies
`max_chars`, `precision`, and `scale` from lexicon params (`type_lexicon.rs:116-121`).

## Engines

One row per engine arm in `lexicon(engine)` (`type_lexicon.rs:82-101`):

| Engine id | Lexicon file | Adapter contract | Catalog facts read | How `enforced` is decided |
| --- | --- | --- | --- | --- |
| `sqlite` | `lexicon/sqlite.json` | `sqlite/contract.rs` | `PRAGMA table_info`, `pragma_table_list`, `pragma_index_list` (`sqlite/exec.rs:162`, `sqlite/contract.rs:38-42`) | Always `false` (`sqlite/contract.rs:67-72`, `lexicon/sqlite.json`) |
| `postgresql` | `lexicon/postgresql.json` | `postgres/contract.rs` | `information_schema.columns` (`data_type`, `udt_name`, `character_maximum_length`, `numeric_precision`, `numeric_scale`) (`postgres/schema.rs:206-210`) | `true` when `max_chars`, `precision`, or `scale` is present (`type_lexicon.rs:126-127`) |
| `cockroachdb` | `lexicon/cockroachdb.json` | `postgres/cockroach_contract.rs` | Same plus `c.crdb_sql_type` (`postgres/schema.rs:199-210`) | Same via `contract_of` (`postgres/cockroach_contract.rs:34`) |
| `mssql` | `lexicon/mssql.json` | `mssql/contract.rs` | `INFORMATION_SCHEMA.COLUMNS` (`DATA_TYPE`, `CHARACTER_OCTET_LENGTH`, `NUMERIC_PRECISION`, `NUMERIC_SCALE`), `SESSIONPROPERTY('ANSI_WARNINGS')` (`mssql/schema.rs:20-21,96`) | `ansi_warnings` and any of `precision`, `scale`, `max_bytes` (`mssql/contract.rs:79-80`) |
| `mysql` | `lexicon/mysql.json` | `mysql/contract.rs` | `information_schema.COLUMNS` (`COLUMN_TYPE`, `CHARACTER_OCTET_LENGTH`), `@@SESSION.sql_mode`, `VERSION()` (`mysql/describe.rs:67-68,124`) | `strict` (`STRICT_TRANS_TABLES` or `STRICT_ALL_TABLES`) and any cap (`mysql/contract.rs:38-41,83`) |
| `mariadb` | `lexicon/mariadb.json` | `mysql/contract.rs` | Same as `mysql` (`mysql/describe.rs:67-68,124`) | Same as `mysql` (`mysql/contract.rs:38-41,83`) |

CockroachDB rides `PostgresEngineAdapter::with_dialect(..., PgDialect::Cockroach)`
(`data-plane-server/src/routes/state_build.rs:112-114`). `postgres/schema.rs:235` emits
`engine: "postgresql"`, while `postgres/schema.rs:199-202` selects `c.crdb_sql_type` and
`postgres/contract.rs:76-80` dispatches to `cockroach_contract::contract`. MariaDB rides
`MysqlEngineAdapter::with_engine_name(..., "mariadb")` (`state_build.rs:126-129`);
`mysql/describe.rs:107` emits `engine: "mysql"`, and `mysql/contract.rs:34-43` picks
`"mariadb"` when `VERSION()` contains `"mariadb"`.

## Checked against real servers on 2026-12-13

Pasted output from a router built from this tree reading a scratch table on each server:

| Engine | Declared | Contract returned |
| --- | --- | --- |
| MySQL 8.0.46 | `bigint unsigned` | integer, unsigned, min 0, max 18446744073709551615 |
| MySQL 8.0.46 | `tinyint(1)` | boolean |
| MySQL 8.0.46 | `varchar(40)` | text, max_chars 40, enforced |
| MySQL 8.0.46 | `text` | text, max_bytes 65535, enforced |
| MySQL 8.0.46 | `year` | min 1901, max 2155 |
| MariaDB 11.4.7 | `uuid` | uuid |
| MariaDB 11.4.7 | `inet6` | network |
| MariaDB 11.4.7 | `json` (reported as `longtext`) | text, large, max_bytes 4294967295 |
| SQL Server | `nvarchar(40)` | text, large + national, max_bytes 80, enforced |
| SQL Server | `decimal(10,2)` | precision 10, scale 2 |
| SQL Server | `tinyint` | unsigned, 0 to 255 |
| CockroachDB v24.3.20 | `varchar(40)` | max_chars 40, enforced |
| CockroachDB v24.3.20 | `text[]` | array |
| CockroachDB v24.3.20 | `timestamptz` | datetime_tz |

SQLite and PostgreSQL are covered by the unit tests only
(`src/data-plane-router/crates/data-plane-pool/src/sqlite/contract_tests.rs`,
`src/data-plane-router/crates/data-plane-pool/src/postgres/contract.rs:126-254`).

## What it does not do

- No contract is emitted for MongoDB (`mongo/convert.rs:119,166`), DynamoDB
  (`dynamodb.rs:1198`), or Redis (no `describe_schema` in `data-plane-pool/src/redis/`).
  Exports exist in the research repo, but nothing ships in `lexicon/`.
- Array element types are not resolved: CockroachDB maps `ARRAY` to `Family::Array`
  without inspecting the element type (`postgres/cockroach_contract.rs:24-29`).
- A malformed embedded lexicon file stays unavailable until a corrected binary is deployed
  (`type_lexicon.rs:75`).
- Outside `numeric`, PostgreSQL catalog `numeric_precision` can count bits rather than
  declared digits (`postgres/contract.rs:38`).
- PostgreSQL extension lookup by UDT name alone can confuse namesakes in other schemas
  (`postgres/contract.rs:57`).
- CockroachDB splits `crdb_sql_type` at the first `" COLLATE"`, which would clip a quoted
  type name containing that substring (`postgres/cockroach_contract.rs:48-50`).
- SQL Server `max_bytes` counts bytes in the stored encoding (UTF-16 for national types,
  collation code page for `char`/`varchar`), which the contract does not name
  (`mssql/contract.rs:69-73`).
- SQL Server `enforced` (`ANSI_WARNINGS`) is read once per describe on one pooled
  connection; another connection may differ, and when off the engine truncates silently
  (`mssql/contract.rs:75-78`).
- MySQL/MariaDB selects the `mariadb` lexicon from `VERSION()`; a fork hiding `"mariadb"`
  gets the `mysql` lexicon where `uuid`/`inet4`/`inet6` read as `unknown`
  (`mysql/contract.rs:32-33`).
- MySQL `tinyint(1)` reads as `boolean` even when holding numbers other than `0`/`1`
  (`mysql/contract.rs:46-48`).
- MariaDB stores `json` as `longtext`, so the catalog cannot tell them apart and the
  contract reports `text` (`mysql/contract.rs:67-68`).
- MySQL `strict` (`sql_mode`) is read once per describe on one pooled connection; with strict
  off it clips and warns, and `STRICT_TRANS_TABLES` alone does not refuse after row 1 on
  MyISAM (`mysql/contract.rs:78-82`).
- MySQL `max_bytes` on the four `TEXT` keys counts bytes in the column's charset (not named
  in the contract), while `CHAR`/`VARCHAR`/`ENUM`/`SET` caps are in characters, not octets
  (`mysql/contract.rs:137-140`).

## Refreshing or adding an engine

The research repository (`engine-types`) is local to the maintainer's machine and not part
of this repository. From its tool headers:

1. Fetch official documentation pages into `cache/ENGINE/` with `types_fetch.py ENGINE`
   (and optionally trim repeated boilerplate with `types_trim.py ENGINE [MIN_WORDS]`).
2. Run several independent research units over the same cache using
   `research-unit.sh ENGINE WHO [MODEL...]` to write `lexicon/ENGINE.WHO.json`.
3. Verify each research file against the file format and `cache/ENGINE/` with
   `types_verify.py ENGINE FILE` until `rejected 0`.
4. Merge verified files with `types_merge.py ENGINE` into `verified/ENGINE.json`, adding
   written rulings in `sources/ENGINE.rulings.json` for every disagreement.
5. Export the compact table with `types_export.py ENGINE [LENDER...]` to `export/ENGINE.json`.
6. Copy `export/ENGINE.json` byte for byte into
   `src/data-plane-router/crates/data-plane-core/lexicon/ENGINE.json`.
7. Add the engine's arm to `lexicon(engine)` in
   `src/data-plane-router/crates/data-plane-core/src/type_lexicon.rs:82-101`.
8. Write the adapter's `contract.rs` with unit tests (`contract_tests.rs`) and wire it into
   `describe_schema`.
9. Check one column of each family against a real server.
