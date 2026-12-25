//! EasyApi: parse a Spring MVC method and copy, export, preview, or upload it.

#[cfg(test)]
mod checks;
mod commands;
mod config;
mod export;
mod i18n;
mod integrations;
mod java;
mod migrate;
mod model;
mod present;
mod spring;
#[cfg(test)]
mod spring_oracle;

use openidea_plugin::{
    Error, Event, EventKind, Invocation, Plugin, endpoints::Endpoint, endpoints::EndpointsProvider,
    host, register_plugin,
};

#[derive(Default)]
struct EasyApi;

impl Plugin for EasyApi {
    fn activate(&mut self, _ctx: &openidea_plugin::Context) -> Result<(), Error> {
        host::subscribe(EventKind::CaretMoved)?;
        host::subscribe(EventKind::EditorFocused)?;
        let _ = host::set_context("target", openidea_plugin::ContextValue::Text("file".into()));
        Ok(())
    }

    fn handle_events(&mut self, events: &[Event], ctx: &Invocation) {
        let mut latest: Option<(String, u32, u32)> = None;
        for event in events {
            match event {
                Event::EditorFocused(Some(path)) => {
                    latest = Some((path.clone(), 0, 0));
                }
                Event::Other { kind, data } if kind == "caret-moved" => {
                    if let Ok(value) = serde_json::from_str::<serde_json::Value>(data) {
                        let path = value
                            .get("path")
                            .and_then(|item| item.as_str())
                            .unwrap_or("");
                        let line = value
                            .get("line")
                            .and_then(|item| item.as_u64())
                            .unwrap_or(0) as u32;
                        let column =
                            value.get("col").and_then(|item| item.as_u64()).unwrap_or(0) as u32;
                        latest = Some((path.to_owned(), line, column));
                    }
                }
                _ => {}
            }
        }
        if let Some((path, line, column)) = latest {
            refresh_file(ctx, &path, line, column);
        }
    }

    fn run_command(
        &mut self,
        id: &str,
        ctx: &Invocation,
        arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        commands::run(id, ctx, arg)
    }
}

impl EndpointsProvider for EasyApi {
    fn endpoints(&mut self, ctx: &Invocation) -> Result<Vec<Endpoint>, Error> {
        commands::endpoints(ctx)
    }
}

fn refresh_file(ctx: &Invocation, path: &str, line: u32, column: u32) {
    if !path.ends_with(".java") {
        let _ = host::set_context("target", openidea_plugin::ContextValue::Text("file".into()));
        return;
    }
    let Some(project) = ctx.project() else {
        return;
    };
    let Ok(text) = project.read_file(path) else {
        return;
    };
    let target = java::classify(&text, line, column);
    let _ = host::set_context("target", openidea_plugin::ContextValue::Text(target.into()));
}

register_plugin!(EasyApi, endpoints);
