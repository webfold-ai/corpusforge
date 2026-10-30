//! The NVIDIA NGC catalog (`nvidia-ngc`). The public catalog search works WITHOUT an API key (probed live 2026-10-30):
//! `GET https://api.ngc.nvidia.com/v2/search/catalog/resources/{MODEL|DATASET|CONTAINER|COLLECTION|HELM_CHART}?q={"query":"...","pageSize":N}`
//! returns HTTP 200 with `results[].resources[]`. Downloading from NGC is a different matter (it generally needs an NGC API key)
//! and is not implemented; this provider is search-only and never sends `NGC_API_KEY`. If NGC starts answering 401/403 to the
//! anonymous search the provider says so (credentials required) instead of returning an empty list.
//! `show` has no verified per-resource endpoint, so it is a search by name that must match the resource id exactly.

use super::http::{url_with, Fetched, Fetcher};
use super::record::{
    truncate_chars, Access, DatasetRecord, Gate, Kind, Provenance, MAX_DESCRIPTION_CHARS,
};
use super::{classify_licence, iso8601, Res, SearchOpts, Source};
use crate::compiler::json::Json;
use std::rc::Rc;

const BASE: &str = "https://api.ngc.nvidia.com/v2/search/catalog/resources";

pub struct Ngc {
    f: Rc<Fetcher>,
}

fn attr<'a>(r: &'a Json, key: &str) -> Option<&'a str> {
    r.get("attributes")?
        .as_arr()?
        .iter()
        .find(|a| a.str_at("key") == Some(key))
        .and_then(|a| a.str_at("value"))
}

impl Ngc {
    pub fn new(f: Rc<Fetcher>) -> Ngc {
        Ngc { f }
    }

    fn query(&self, text: &str, kind: Kind, n: usize) -> Res<Fetched> {
        let ty = match kind {
            Kind::Model => "MODEL",
            Kind::Dataset => "DATASET",
        };
        let q = Json::obj()
            .with("query", Json::s(text))
            .with("pageSize", Json::Int(n.clamp(1, 100) as i64))
            .canonical();
        let url = url_with(&format!("{BASE}/{ty}"), &[("q", &q)]);
        let r = self.f.get(&url, &[])?;
        match r.status {
            200 => Ok(r),
            401 | 403 => Err(format!(
                "nvidia-ngc: credentials required (HTTP {} from the catalog search). The anonymous search worked when this provider was written; \
                 NGC_API_KEY is not used because the auth scheme for the search is unverified. No results were fetched.",
                r.status
            )),
            s => Err(format!("nvidia-ngc: HTTP {s} for {url}")),
        }
    }

    fn records(&self, r: &Fetched, kind: Kind, query: &str) -> Res<Vec<DatasetRecord>> {
        let j = r.json()?;
        let mut out = Vec::new();
        for group in j
            .get("results")
            .and_then(Json::as_arr)
            .ok_or("nvidia-ngc: response has no results array")?
        {
            for res in group.get("resources").and_then(Json::as_arr).unwrap_or(&[]) {
                if let Some(rec) = self.record(res, kind, r, query) {
                    out.push(rec);
                }
            }
        }
        Ok(out)
    }

    fn record(
        &self,
        j: &Json,
        kind: Kind,
        fetched: &Fetched,
        query: &str,
    ) -> Option<DatasetRecord> {
        let rid = j.str_at("resourceId")?;
        let org = j.str_at("orgName").unwrap_or("");
        let team = j.str_at("teamName").unwrap_or("");
        let name = j.str_at("name").unwrap_or(rid);
        let seg = if kind == Kind::Model {
            "models"
        } else {
            "resources"
        };
        let url = if team.is_empty() {
            format!("https://catalog.ngc.nvidia.com/orgs/{org}/{seg}/{name}")
        } else {
            format!("https://catalog.ngc.nvidia.com/orgs/{org}/teams/{team}/{seg}/{name}")
        };
        let mut r = DatasetRecord::new(
            "nvidia-ngc",
            &format!("ngc:{rid}"),
            kind,
            j.str_at("displayName").unwrap_or(name),
            &url,
        );
        r.description =
            truncate_chars(j.str_at("description").unwrap_or(""), MAX_DESCRIPTION_CHARS);
        // The search payload has no licence field: recorded as null / unknown rather than guessed from the publisher.
        r.licence = classify_licence(None);
        r.access = Access {
            gated: Gate::Unknown,
            auth_required: None,
            terms_acceptance: None,
        };
        r.size_bytes = attr(j, "latestVersionSizeInBytes").and_then(|s| s.parse().ok());
        if let Some(f) = attr(j, "format") {
            r.formats.push(f.to_string());
        }
        if let Some(Json::Arr(labels)) = j.get("labels") {
            for l in labels {
                let (Some(k), Some(vs)) = (l.str_at("key"), l.get("values").and_then(Json::as_arr))
                else {
                    continue;
                };
                for v in vs.iter().filter_map(Json::as_str) {
                    r.tags.push(format!("{k}:{v}"));
                }
            }
        }
        r.updated_at = j.str_at("dateModified").map(String::from);
        r.retrieved_at = iso8601(self.f.now_s() as u64);
        r.discovered_via = "ngc-catalog:search".into();
        r.provenance = Provenance {
            query: query.to_string(),
            endpoint: fetched.url.clone(),
            http_status: fetched.status,
            response_sha256: fetched.sha256.clone(),
            note: Some("the NGC search payload carries no licence; see the resource page".into()),
        };
        // `latestVersionIdStr` is a version label like "2.0", not a commit sha, so `revision` stays null.
        r.extra = Some(
            Json::obj()
                .with(
                    "latest_version",
                    attr(j, "latestVersionIdStr").map_or(Json::Null, Json::s),
                )
                .with(
                    "guest_access",
                    j.get("guestAccess").cloned().unwrap_or(Json::Null),
                )
                .with("org", Json::s(org))
                .with("team", Json::s(team)),
        );
        Some(r)
    }
}

impl Source for Ngc {
    fn name(&self) -> &'static str {
        "nvidia-ngc"
    }

    fn kinds(&self) -> &'static [Kind] {
        &[Kind::Dataset, Kind::Model]
    }

    fn search(&self, query: &str, opts: &SearchOpts) -> Res<Vec<DatasetRecord>> {
        let kind = opts.kind.unwrap_or(Kind::Dataset);
        let r = self.query(query, kind, opts.limit)?;
        let mut v = self.records(&r, kind, query)?;
        v.truncate(opts.limit);
        Ok(v)
    }

    fn show(&self, id: &str) -> Res<DatasetRecord> {
        let rid = id.strip_prefix("ngc:").unwrap_or(id);
        let name = rid.rsplit('/').next().unwrap_or(rid);
        for kind in [Kind::Model, Kind::Dataset] {
            let r = self.query(name, kind, 50)?;
            if let Some(rec) = self
                .records(&r, kind, id)?
                .into_iter()
                .find(|x| x.id == format!("ngc:{rid}"))
            {
                return Ok(rec);
            }
        }
        Err(format!(
            "nvidia-ngc: no resource with id '{rid}' found by searching for '{name}'"
        ))
    }
}
