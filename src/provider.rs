//! The service provider: `LogViewerServiceProvider` and the `LogViewer` facade's `auth()`.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use laravel::config::{Config, Env};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;
use laravel::http::IntoMiddleware;
use laravel::routing::RouteGroup;

use crate::config::{HostConfig, LogViewerConfig};
use crate::files::{LogFile, LogFolder};
use crate::http::{Gates, GroupMiddleware};

/// Registers the [`LogViewerConfig`] section, the authorization callbacks, the UI and its API:
///
/// ```ignore
/// Application::configure()
///     .with_providers(|providers| {
///         providers.add(
///             LogViewerServiceProvider::new()
///                 .middleware(laravel::auth::Authenticate)
///                 .view_log_viewer(|request| Box::pin(async move { request.header("x-admin").is_some() }))
///                 .delete_log_file(|_request, file| Box::pin(async move { file.name != "laravel.log" })),
///         );
///     })
/// ```
#[derive(Clone, Default)]
pub struct LogViewerServiceProvider {
    gates: Gates,
    middleware: Vec<GroupMiddleware>,
    api_middleware: Vec<GroupMiddleware>,
}

impl LogViewerServiceProvider {
    /// Creates the provider.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Who may open Log Viewer: `LogViewer::auth(fn ($request) => ...)`. It's checked before the
    /// [`view_log_viewer`](Self::view_log_viewer) gate.
    #[must_use]
    pub fn auth(mut self, auth: impl Fn(&http::request::Parts) -> BoxFuture<'_, bool> + Send + Sync + 'static) -> Self {
        self.gates.auth = Some(Arc::new(auth));
        self
    }

    /// The `viewLogViewer` gate: who may open Log Viewer. Without it or [`auth`](Self::auth),
    /// everyone may, except in production while `require_auth_in_production` is on.
    #[must_use]
    pub fn view_log_viewer(
        mut self,
        gate: impl Fn(&http::request::Parts) -> BoxFuture<'_, bool> + Send + Sync + 'static,
    ) -> Self {
        self.gates.view_log_viewer = Some(Arc::new(gate));
        self
    }

    /// The `downloadLogFile` gate. Without it, every file may be downloaded.
    #[must_use]
    pub fn download_log_file(
        mut self,
        gate: impl Fn(&http::request::Parts, LogFile) -> BoxFuture<'_, bool> + Send + Sync + 'static,
    ) -> Self {
        self.gates.download_log_file = Some(Arc::new(gate));
        self
    }

    /// The `deleteLogFile` gate. Without it, every file may be deleted.
    #[must_use]
    pub fn delete_log_file(
        mut self,
        gate: impl Fn(&http::request::Parts, LogFile) -> BoxFuture<'_, bool> + Send + Sync + 'static,
    ) -> Self {
        self.gates.delete_log_file = Some(Arc::new(gate));
        self
    }

    /// The `downloadLogFolder` gate. Without it, every folder may be downloaded.
    #[must_use]
    pub fn download_log_folder(
        mut self,
        gate: impl Fn(&http::request::Parts, LogFolder) -> BoxFuture<'_, bool> + Send + Sync + 'static,
    ) -> Self {
        self.gates.download_log_folder = Some(Arc::new(gate));
        self
    }

    /// The `deleteLogFolder` gate. Without it, every folder may be deleted.
    #[must_use]
    pub fn delete_log_folder(
        mut self,
        gate: impl Fn(&http::request::Parts, LogFolder) -> BoxFuture<'_, bool> + Send + Sync + 'static,
    ) -> Self {
        self.gates.delete_log_folder = Some(Arc::new(gate));
        self
    }

    /// Adds middleware to the UI's routes: an entry of `middleware`. The routes always run in the
    /// `web` group with [`AuthorizeLogViewer`](crate::AuthorizeLogViewer).
    #[must_use]
    pub fn middleware<M>(mut self, middleware: M) -> Self
    where
        M: IntoMiddleware + Clone + Send + Sync + 'static,
    {
        self.middleware.push(Arc::new(move |group: RouteGroup<'_>| {
            group.middleware(middleware.clone())
        }));
        self
    }

    /// Adds middleware to the API's routes: an entry of `api_middleware`. The routes always run
    /// in the `web` group with [`AuthorizeLogViewer`](crate::AuthorizeLogViewer).
    #[must_use]
    pub fn api_middleware<M>(mut self, middleware: M) -> Self
    where
        M: IntoMiddleware + Clone + Send + Sync + 'static,
    {
        self.api_middleware.push(Arc::new(move |group: RouteGroup<'_>| {
            group.middleware(middleware.clone())
        }));
        self
    }
}

fn ucfirst(text: &str) -> String {
    let mut characters = text.chars();
    characters
        .next()
        .map(|first| first.to_uppercase().chain(characters).collect())
        .unwrap_or_default()
}

impl ServiceProvider for LogViewerServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
        let url = config.app.url.clone();
        let environment = config.app.env.to_string();
        let section = config.section_mut::<LogViewerConfig>();
        // `'back_to_system_url' => config('app.url')`
        if section.back_to_system_url.is_none() && !url.is_empty() {
            section.back_to_system_url = Some(url);
        }
        // `'hosts' => ['local' => ['name' => ucfirst(env('APP_ENV', 'local'))]]`
        if section.hosts.is_empty() {
            section.hosts.push(HostConfig::local("local", ucfirst(&environment)));
        }
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));
        app.instance(self.gates.clone());
        let config = app.config().section::<LogViewerConfig>().clone();
        if !config.enabled {
            return;
        }
        let middleware = self.middleware.clone();
        let api_middleware = self.api_middleware.clone();
        app.routing()
            .web(move |route| crate::http::routes(route, &config, &middleware, &api_middleware));
    }
}
