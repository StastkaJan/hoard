//! Vectorize (V2) through a hand-written `wasm-bindgen` extern: workers-rs has no binding.
//! Only what Hoard needs: `upsert`, `query`, `deleteByIds`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use worker::{Env, Error, Result};

#[wasm_bindgen]
extern "C" {
    /// The `VectorizeIndex` object the runtime puts on `env`.
    #[derive(Debug, Clone)]
    pub type VectorizeSys;

    #[wasm_bindgen(method, catch)]
    fn upsert(
        this: &VectorizeSys,
        vectors: JsValue,
    ) -> std::result::Result<js_sys::Promise, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn query(
        this: &VectorizeSys,
        vector: JsValue,
        options: JsValue,
    ) -> std::result::Result<js_sys::Promise, JsValue>;

    #[wasm_bindgen(method, catch, js_name = deleteByIds)]
    fn delete_by_ids(
        this: &VectorizeSys,
        ids: JsValue,
    ) -> std::result::Result<js_sys::Promise, JsValue>;
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Vector {
    /// ≤ 64 bytes.
    pub id: String,
    pub values: Vec<f32>,
    /// Filterable only for properties that had a metadata index before the insert.
    pub metadata: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryOptions {
    /// ≤ 100 without metadata/values, ≤ 50 with them.
    pub top_k: u32,
    /// `{"source": "x"}`, `{"source": {"$in": [..]}}`, …
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter: Option<Value>,
    /// "none" | "indexed" | "all".
    pub return_metadata: &'static str,
    pub return_values: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Match {
    pub id: String,
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Matches {
    pub matches: Vec<Match>,
    pub count: u32,
}

/// V2 mutations are async: the id says the change was queued, not that queries see it yet.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mutation {
    pub mutation_id: String,
}

pub struct Vectorize(VectorizeSys);

impl Vectorize {
    pub fn from_env(env: &Env, binding: &str) -> Result<Self> {
        let v = js_sys::Reflect::get(env, &JsValue::from_str(binding))?;
        if v.is_undefined() {
            return Err(Error::RustError(format!(
                "binding `{binding}` is undefined"
            )));
        }
        // Not `Env::get_binding`: it checks a constructor name that Vectorize does not promise.
        Ok(Self(v.unchecked_into()))
    }

    pub async fn upsert(&self, vectors: &[Vector]) -> Result<Mutation> {
        let p = self.0.upsert(to_js(vectors)?)?;
        from_js(JsFuture::from(p).await?)
    }

    pub async fn query(&self, vector: &[f32], options: &QueryOptions) -> Result<Matches> {
        let p = self.0.query(to_js(vector)?, to_js(options)?)?;
        from_js(JsFuture::from(p).await?)
    }

    pub async fn delete_by_ids(&self, ids: &[String]) -> Result<Mutation> {
        let p = self.0.delete_by_ids(to_js(ids)?)?;
        from_js(JsFuture::from(p).await?)
    }
}

/// Maps as plain objects (the default serializer makes JS `Map`s, which Vectorize ignores).
fn to_js<T: Serialize + ?Sized>(v: &T) -> Result<JsValue> {
    Ok(v.serialize(&serde_wasm_bindgen::Serializer::json_compatible())?)
}

fn from_js<T: for<'de> Deserialize<'de>>(v: JsValue) -> Result<T> {
    Ok(serde_wasm_bindgen::from_value(v)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // The JS side sees the same shape `serde_json` does (json_compatible serializer).
    #[test]
    fn wire_shapes_match_the_vectorize_api() {
        let o = QueryOptions {
            top_k: 50,
            filter: Some(json!({"source": "kb"})),
            return_metadata: "none",
            return_values: false,
        };
        assert_eq!(
            serde_json::to_value(&o).unwrap(),
            json!({"topK": 50, "filter": {"source": "kb"}, "returnMetadata": "none", "returnValues": false})
        );
        let v = Vector {
            id: "1".into(),
            values: vec![0.5],
            metadata: json!({"source": "kb"}).as_object().unwrap().clone(),
        };
        assert_eq!(
            serde_json::to_value([v]).unwrap(),
            json!([{"id": "1", "values": [0.5], "metadata": {"source": "kb"}}])
        );
        let m: Matches = serde_json::from_value(
            json!({"count": 1, "matches": [{"id": "1", "score": 0.9, "metadata": {}}]}),
        )
        .unwrap();
        assert_eq!(m.matches[0].id, "1");
        let u: Mutation = serde_json::from_value(json!({"mutationId": "m"})).unwrap();
        assert_eq!(u.mutation_id, "m");
    }
}
