use super::*;
use decision::bundle;

impl Service {
    fn bundle_candidates(
        &mut self,
        request: &Value,
        query: &str,
        meaning: bool,
    ) -> Result<(Vec<Value>, bool)> {
        let mut slot = request.clone();
        slot["query"] = json!(query);
        slot["limit"] = json!(bundle::LIMIT);
        slot["prefix_last"] = json!(false);
        slot["meaning"] = json!(meaning);
        let reply = self.search_prepared(&slot, Some((None, None)), &mut None)?;
        let mut rows = reply["hits"].as_array().cloned().unwrap_or_default();
        if let Some(searcher) = self.main_searcher()? {
            for row in &mut rows {
                if let Some(source) = row["segment_id"]
                    .as_i64()
                    .filter(|_| row["segment"] != "name")
                    .and_then(|id| searcher.text_of_segment(id).ok().flatten())
                {
                    row["bundle_evidence"] = json!(source.chars().take(1800).collect::<String>());
                }
            }
        }
        Ok((rows, reply["meaning"] == true))
    }

    pub(super) fn bundle(
        &mut self,
        request: &Value,
        company: &str,
        config: Option<DecisionConfig>,
        finish: &mut Option<DeferredSearch>,
    ) -> Result<Value> {
        let empty = || std::array::from_fn(|_| Vec::new());
        if request["meaning"] == false {
            return Ok(json!({"hits":[],"strong":0,"meaning":false}));
        }
        if company.is_empty() {
            return Ok(bundle::reply(
                empty(),
                [None, None, None],
                "needs_company",
                Value::Null,
                false,
            ));
        }
        if company.chars().count() > 120
            || company.chars().any(char::is_control)
            || request.get("image").is_some_and(|value| !value.is_null())
            || request["mode"] == "metadata"
        {
            return Err(anyhow!("bundle requires a company name and a text search"));
        }
        let mut groups = empty();
        let mut meaning = false;
        let arabic = request["query"]
            .as_str()
            .is_some_and(|query| query.trim_start().starts_with("حزمة:"));
        for (group, query) in groups
            .iter_mut()
            .zip(bundle::retrieval_queries(company, arabic))
        {
            let (hits, semantic) = self.bundle_candidates(request, &query, true)?;
            meaning |= semantic;
            *group = hits;
        }
        if request["bundle_verify"] == false {
            let top = std::array::from_fn(|index| groups[index].first().cloned());
            return Ok(bundle::reply(
                groups,
                top,
                "unverified",
                Value::Null,
                meaning,
            ));
        }
        if let Some(config) = config
            .or(DecisionConfig::from_env()?)
            .filter(DecisionConfig::uses_model)
        {
            if request["bundle_references"] != false {
                if let Some(reference) = bundle::reference_for_retrieval(&groups[1], company) {
                    let (mut linked, _) = self.bundle_candidates(request, &reference, false)?;
                    linked.retain(|row| bundle::has_invoice_reference(row, company, &reference));
                    for row in &groups[2] {
                        if !linked.iter().any(|already| already["path"] == row["path"]) {
                            linked.push(row.clone());
                        }
                    }
                    linked.truncate(bundle::LIMIT);
                    groups[2] = linked;
                }
            }
            let company = company.to_owned();
            let use_model = request["bundle_model"] != false;
            *finish = Some(Box::new(move |_| {
                bundle::verify(&config, &company, groups, meaning, use_model)
            }));
            return Ok(json!({}));
        }
        Ok(bundle::reply(
            groups,
            [None, None, None],
            "unavailable",
            Value::Null,
            meaning,
        ))
    }
}
