use super::*;
use crate::docker::resources::{self, Page};

impl Task {
    pub(super) async fn refresh_resources(&self, runtime: &ContainerRuntime, page: Page) {
        let result = self.resource_output(runtime, page).await;
        self.with(|inner, state| {
            apply_docker(inner, state, runtime, |base, _| {
                let resources = Arc::make_mut(&mut base.resources);
                match page {
                    Page::Images => resources
                        .images
                        .update(result.and_then(|text| resources::parse_images(&text))),
                    Page::Volumes => resources
                        .volumes
                        .update(result.and_then(|text| resources::parse_volumes(&text))),
                    Page::Networks => resources
                        .networks
                        .update(result.and_then(|text| resources::parse_networks(&text))),
                    Page::Containers => {}
                }
            })
        });
    }

    async fn resource_output(
        &self,
        runtime: &ContainerRuntime,
        page: Page,
    ) -> Result<String, String> {
        let tool = self.tool(runtime);
        let output = checked(
            self.exec(Self::docker_line(runtime, resources::list(tool, page)))
                .await?,
        )?;
        let mut ids = output
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        ids.sort();
        ids.dedup();
        if ids.len() > 10_000 {
            return Err("资源超过 10000 项，暂不支持一次展示；未替换上次结果".into());
        }
        let mut text = String::new();
        for batch in ids.chunks(docker::INSPECT_BATCH) {
            let words = resources::inspect(tool, page, batch).map_err(|err| err.to_string())?;
            let part = checked(self.exec(Self::docker_line(runtime, words)).await?)?;
            if text.len() + part.len() > MAX_OUTPUT {
                return Err("资源详情过大，未替换上次结果".into());
            }
            text.push_str(&part);
            text.push('\n');
        }
        Ok(text)
    }
}

fn checked(output: ExecOutput) -> Result<String, String> {
    if !output.status.success() {
        return Err(explain_failure(&output));
    }
    if output.truncated {
        return Err("资源列表过大，返回结果被截断".into());
    }
    Ok(output.stdout_text())
}
