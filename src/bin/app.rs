use anyhow::{Context, Error, Result};
use axum::{http::HeaderValue, Router};
use chrono::Local;
use clap::{Parser, Subcommand};
use common::config::AppConfig;
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};
use tokio::{net::TcpListener, sync::watch};
use tower_http::cors::{Any, CorsLayer};
use tracing_subscriber::EnvFilter;

use adapter::{
    aprs::connect_aprsis_with,
    database::connect::{
        backup_database, connect_database_with, optimize_database, reset_database, restore_database,
    },
    geomag::connect_geomag_with,
    minikvs::MiniKvs,
};
use api::handler::{admin, auth::AdminAuth, v2};
use registry::{AppRegistry, AppState};
use utoipa_swagger_ui::SwaggerUi;

/// POTA ログ共有コードを同時に持てる数の上限(1 件は 200 バイトほど)
const SHARE_KVS_CAPACITY: usize = 4096;

#[derive(Parser)]
#[command(name = "sotaapp2")]
#[command(about = "SOTA/POTA Application Server", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the application server (default)
    Serve,

    /// Database maintenance commands
    Db {
        #[command(subcommand)]
        action: DbCommands,
    },
}

#[derive(Subcommand)]
enum DbCommands {
    /// Backup database to a file
    Backup {
        /// Output file path (default: /data/backup_YYYYMMDD_HHMMSS.db)
        #[arg(short, long)]
        output: Option<String>,
    },

    /// Restore database from a backup file
    Restore {
        /// Backup file path to restore from
        #[arg(short, long)]
        input: String,
    },

    /// Reset database (WARNING: destroys all data)
    Reset {
        /// Skip confirmation prompt
        #[arg(long)]
        force: bool,
    },

    /// Optimize database (VACUUM, ANALYZE)
    Optimize,

    /// Run pending migrations
    Migrate,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Some(Commands::Db { action }) => handle_db_command(action).await,
        Some(Commands::Serve) | None => bootstrap().await,
    }
}

async fn handle_db_command(action: DbCommands) -> Result<()> {
    // 最低限のログ初期化
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new("info"))
        .init();

    let config = AppConfig::new()?;
    let db_path = config.database.replace("sqlite:", "");

    match action {
        DbCommands::Backup { output } => {
            let backup_path = output.unwrap_or_else(|| {
                let timestamp = Local::now().format("%Y%m%d_%H%M%S");
                format!("/data/backup_{}.db", timestamp)
            });
            backup_database(&db_path, &backup_path)?;
            println!("Backup created: {}", backup_path);
        }

        DbCommands::Restore { input } => {
            println!("Restoring database from: {}", input);
            println!("WARNING: This will overwrite the current database!");
            restore_database(&input, &db_path)?;
            println!("Database restored successfully.");
        }

        DbCommands::Reset { force } => {
            if !force {
                println!("WARNING: This will DELETE ALL DATA in the database!");
                println!("Use --force to confirm.");
                return Ok(());
            }
            println!("Resetting database...");
            reset_database(&config).await?;
            println!("Database reset completed.");
        }

        DbCommands::Optimize => {
            println!("Optimizing database...");
            let pool = connect_database_with(&config).await?;
            sqlx::query("PRAGMA optimize")
                .execute(pool.inner_ref())
                .await?;
            sqlx::query("VACUUM").execute(pool.inner_ref()).await?;
            sqlx::query("ANALYZE").execute(pool.inner_ref()).await?;
            println!("Database optimization completed.");
        }

        DbCommands::Migrate => {
            println!("Running migrations...");
            let m =
                sqlx::migrate::Migrator::new(std::path::Path::new(&config.migration_path)).await?;
            let pool = sqlx::sqlite::SqlitePool::connect(&config.database).await?;
            m.run(&pool).await?;
            println!("Migrations completed.");
        }
    }

    Ok(())
}

async fn bootstrap() -> Result<()> {
    // 起動時刻を記録（admin metricsで使用）
    admin::init_start_time();

    let config = AppConfig::new()?;

    let filter = EnvFilter::new(&config.log_level);
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_file(true)
        .with_line_number(true)
        .init();

    let pool = connect_database_with(&config).await?;

    // サーバー起動後5分待ってからDB最適化（起動直後のDBロック競合を避けるため）
    let pool_for_optimize = pool.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(300)).await;
        if let Err(e) = optimize_database(&pool_for_optimize).await {
            tracing::error!("Database optimization failed: {:?}", e);
        }
    });

    let aprs = connect_aprsis_with(&config).await?;
    let geomag = connect_geomag_with(&config).await?;
    let minikvs = Arc::new(MiniKvs::new(config.auth_token_ttl, config.kvs_capacity));
    let module = AppRegistry::new(&config, pool, aprs, geomag, minikvs);
    let share_kvs = Arc::new(MiniKvs::new(config.auth_token_ttl, SHARE_KVS_CAPACITY));
    let app_state = AppState::new(module, config.clone(), share_kvs);
    let job_state = app_state.clone();

    let admin_auth = AdminAuth::new(
        app_state.access_verifier(),
        app_state.admin_users(),
        config.admin_dev_email.clone(),
    );
    if config.cf_access_team_domain.is_some() != config.cf_access_aud.is_some() {
        tracing::warn!(
            "CF_ACCESS_TEAM_DOMAIN と CF_ACCESS_AUD は両方そろわないと効きません(Access の検証は無効のまま)"
        );
    }
    if config.cf_access_team_domain.is_none()
        && config.cf_access_aud.is_none()
        && config.admin_dev_email.is_none()
    {
        tracing::warn!(
            "Cloudflare Access が設定されていないので、管理画面には誰も入れません(CF_ACCESS_TEAM_DOMAIN と CF_ACCESS_AUD)"
        );
    }
    if config.admin_dev_email.is_some() {
        tracing::warn!("ADMIN_DEV_EMAIL が有効です(開発用。管理画面に認証なしで入れます)");
    }

    let cors = match config.cors_origin.clone() {
        Some(origin) => {
            let header_value = origin
                .parse::<HeaderValue>()
                .expect("Invalid CORS origin header value in configuration");
            CorsLayer::new()
                .allow_origin(header_value)
                .allow_headers(Any)
                .allow_methods(Any)
        }
        None => CorsLayer::new()
            .allow_origin(Any)
            .allow_headers(Any)
            .allow_methods(Any),
    };

    // OpenAPIレベルに応じてSwagger UIを設定
    let openapi_level = config.openapi_level;
    // MCP サーバー(MCP Apps)。受け付ける Host は MCP_ALLOWED_HOSTS(カンマ区切り)で上書きできる
    let mcp_hosts: Vec<String> = std::env::var("MCP_ALLOWED_HOSTS")
        .ok()
        .map(|v| {
            v.split(',')
                .map(|h| h.trim().to_string())
                .filter(|h| !h.is_empty())
                .collect()
        })
        .filter(|hosts: &Vec<String>| !hosts.is_empty())
        .unwrap_or_else(|| {
            api::handler::mcp::DEFAULT_ALLOWED_HOSTS
                .iter()
                .map(|h| h.to_string())
                .collect()
        });
    let mut app = Router::new()
        .merge(v2::routes(admin_auth))
        .merge(api::handler::mcp::routes(&app_state, mcp_hosts));

    if let Some(openapi_doc) = api::create_api_doc(openapi_level) {
        let swagger_path = "/api/v2/docs";
        let openapi_json_path = "/api/v2/docs/openapi.json";
        tracing::info!(
            "OpenAPI enabled (level={:?}): {}",
            openapi_level,
            swagger_path
        );
        app = app.merge(SwaggerUi::new(swagger_path).url(openapi_json_path, openapi_doc));
    } else {
        tracing::info!("OpenAPI disabled");
    }

    let app = app
        .with_state(app_state)
        .layer(cors)
        .fallback_service(api::handler::static_files::static_router("static"));

    let ip_addr: IpAddr = config.host.parse().context("無効なIPアドレス")?;
    let addr = SocketAddr::new(ip_addr, config.port);
    let listener = TcpListener::bind(&addr).await?;
    let http = async {
        axum::serve(listener, app)
            .with_graceful_shutdown(shudown_signal(config.shutdown_rx.clone()))
            .await
            .map_err(Error::from)
    };
    let job_monitor = async { api::aggregator::builder::build(&config, &job_state).await };

    tracing::info!("DATABASE_URL = {}", config.database);
    tracing::info!("Listening on {}", addr);

    let _res = tokio::join!(job_monitor, http);

    Ok(())
}

async fn shudown_signal(mut shutdown_rx: watch::Receiver<bool>) {
    let _ = shutdown_rx.changed().await;
    tracing::info!("Shutdowm axum server.");
}
