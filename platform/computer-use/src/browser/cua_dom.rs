/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

//! Visible DOM references share the existing Tab reference allocator and CDP.

use super::*;
use crate::browser::{DomCuaElement, DomElement, ElementRef};
use serde::Deserialize;

const SNAPSHOT: &str = concat!(
    "function(request){return (",
    include_str!("cua_dom.js"),
    ")(request,",
    include_str!("protected-input.js"),
    ");}"
);
const MAX_ELEMENTS: usize = 200;
const MAX_CHARS: usize = 20_000;
const FRAME_BUDGET: Duration = Duration::from_secs(1);
const CAPTURE_METADATA: &str = r#"function(){return {viewport:this.viewport,clip:this.clip,items:this.items.map(({order,point,role,name,value,checked,focused,bounds})=>({point,role,name,order,value,checked,focused,bounds})),frames:this.frames.map(({rect,size,order})=>({rect,size,order}))};}"#;

fn shared_child_deadline(
    deadline: &mut Option<tokio::time::Instant>,
    main_completed: tokio::time::Instant,
) -> tokio::time::Instant {
    *deadline.get_or_insert(main_completed + FRAME_BUDGET)
}

#[derive(Deserialize)]
struct Capture {
    viewport: [f64; 4],
    clip: [f64; 4],
    items: Vec<Row>,
    frames: Vec<Child>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    point: [f64; 2],
    role: String,
    name: String,
    order: usize,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    checked: Option<bool>,
    #[serde(default)]
    focused: Option<bool>,
    #[serde(default)]
    bounds: Option<[i32; 4]>,
}
#[derive(Deserialize)]
struct Child {
    order: usize,
    rect: [f64; 4],
    size: [f64; 2],
}
struct Scope {
    frame: frames::Frame,
    used: Vec<frames::Frame>,
    clip: Option<[f64; 4]>,
    offset: [f64; 2],
}
fn intersection(a: [f64; 4], b: [f64; 4]) -> Option<[f64; 4]> {
    let value = [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ];
    (value.iter().all(|x| x.is_finite()) && value[2] > value[0] && value[3] > value[1])
        .then_some(value)
}
fn child_clip(rect: [f64; 4], clip: [f64; 4]) -> Option<[f64; 4]> {
    intersection(rect, clip).map(|r| {
        [
            r[0] - rect[0],
            r[1] - rect[1],
            r[2] - rect[0],
            r[3] - rect[1],
        ]
    })
}
impl Tab {
    async fn cua_dom_nodes(
        &self,
        frame: &frames::Frame,
        object: &str,
        collection: &str,
        resources: &Resources,
    ) -> Result<Vec<frames::NodeIdentity>, ToolError> {
        let array=cdp_value(self.frame_observation(frame.session.as_deref(),"Runtime.callFunctionOn",json!({
            "objectId":object,"functionDeclaration":"function(collection){return this[collection].map(row=>row.element);}",
            "arguments":[{"value":collection}],"returnByValue":false,"objectGroup":resources.group,
        })).await?)?;
        let array = array["objectId"]
            .as_str()
            .ok_or_else(|| failed("DOM projection node array is unavailable"))?;
        let properties = self
            .frame_property_handles(
                frame.session.as_deref(),
                json!({"objectId":array,"ownProperties":true}),
            )
            .await?;
        let mut objects = properties
            .iter()
            .filter_map(|property| {
                Some((
                    property.name.parse::<usize>().ok()?,
                    property.value.as_ref()?.object_id.clone()?,
                ))
            })
            .collect::<Vec<_>>();
        objects.sort_by_key(|(index, _)| *index);
        if objects
            .iter()
            .enumerate()
            .any(|(expected, (index, _))| expected != *index)
        {
            return Err(failed("DOM projection node handle indices are incomplete"));
        }
        // Independent description requests share the existing connection's
        // bounded writer instead of adding a round trip per visible element.
        let nodes = futures_util::future::join_all(objects.iter().map(|(_, object)| {
            self.frame_node_identity(frame.session.as_deref(), json!({"objectId":object}))
        }))
        .await;
        nodes.into_iter().collect()
    }
    pub(super) async fn cua_dom_snapshot(
        &mut self,
        proof: &origin::DocumentOrigin,
        call: crate::browser::BrowserCall<'_>,
    ) -> Result<Value, ToolError> {
        self.refs.clear();
        self.ax.begin_dom(&proof.document_identity().frame_token());
        let resources = Resources::new();
        let document = self.document();
        let result=async {
            let catalog=self.frame_catalog().await?;
            let main=catalog.main()?;
            let mut frame_deadline=None;
            let mut pending=vec![Scope{frame:main.clone(),used:vec![main],clip:None,offset:[0.,0.]}];

            let mut elements=Vec::new();
            let mut characters=0;
            while let Some(scope)=pending.pop() {
                if elements.len()>=MAX_ELEMENTS || characters>=MAX_CHARS {break;}
                let child=scope.used.len()>1;
                let child_deadline=if child {Some(frame_deadline.expect("main projection establishes the child window"))} else {None};
                if child_deadline.is_some_and(|deadline|tokio::time::Instant::now()>=deadline) {continue;}
                check_input(call.cancellation)?;
                let effect=self.read_effect();
                let work=async {
                    proof.check_current(self).await?;
                    resources.register(&scope.frame);
                    let world=self.browser_world(&scope.frame).await?;
                    let maximum=MAX_ELEMENTS-elements.len();
                    let raw=cdp_value(self.frame_observation(scope.frame.session.as_deref(),"Runtime.callFunctionOn",json!({
                        "executionContextId":world,"functionDeclaration":SNAPSHOT,
                        "arguments":[{"value":{"clip":scope.clip,"maxElements":maximum,"maxChars":MAX_CHARS-characters,"overlayRootIds":["codex-agent-overlay-root"]}}],
                        "returnByValue":false,"objectGroup":resources.group,
                    })).await?)?;
                    let object=raw["objectId"].as_str().ok_or_else(||failed("Visible DOM projection did not return an object"))?.to_owned();
                    let metadata=cdp_value(self.frame_observation(scope.frame.session.as_deref(),"Runtime.callFunctionOn",json!({
                        "objectId":object,"functionDeclaration":CAPTURE_METADATA,
                        "returnByValue":true,"objectGroup":resources.group,
                    })).await?)?;
                    let capture:Capture=serde_json::from_value(metadata["value"].clone()).map_err(failed)?;
                    if !capture.viewport.iter().chain(capture.clip.iter()).all(|v|v.is_finite()) {return Err(failed("Visible DOM viewport is not finite"));}
                    let nodes=self.cua_dom_nodes(&scope.frame,&object,"items",&resources).await?;
                    let owners=self.cua_dom_nodes(&scope.frame,&object,"frames",&resources).await?;
                    if nodes.len()!=capture.items.len() || owners.len()!=capture.frames.len() {return Err(failed("DOM projection node handles are incomplete"));}
                    if !self.frame_scopes_current(&scope.used).await? {return Err(failed("frame changed during visible DOM snapshot"));}
                    Ok((capture,nodes,owners))
                };
                let captured=if let Some(deadline)=child_deadline {
                    tokio::select! {biased;
                        ()=call.cancellation.cancelled()=>return Err(effect?.interrupted("Visible DOM read cancelled")),
                        value=tokio::time::timeout_at(deadline,work)=>match value {Ok(value)=>value,Err(_)=>continue},
                    }
                }else{cancellable_observation(effect?,call.cancellation,work).await};
                let (capture,nodes,owners)=match captured {
                    Ok(value)=>value,
                    Err(ToolError::Failed(_)) if child=>continue,
                    Err(error)=>return Err(error),
                };
                if intersection(capture.viewport,capture.clip).is_none() {continue;}
                let limit=MAX_CHARS;
                let mut stopped=None;
                for (index,row) in capture.items.iter().enumerate() {
                    check_input(call.cancellation)?;
                    let node=&nodes[index];
                    let element=DomElement {backend:node.backend_node_id.ok_or_else(||failed("DOM node lacks its backend identity"))?,frame:Some(scope.frame.clone())};
                    let id=self.ax.dom_reference(&proof.document_identity().frame_token(),&element)?;
                    let length=row.name.encode_utf16().count()+row.role.encode_utf16().count();
                    if length>limit-characters || elements.len()>=MAX_ELEMENTS {stopped=Some(row.order);break;}
                    self.refs.insert(id,ElementRef::DomCua(DomCuaElement{element,used:scope.used.clone()}));
                    let mut entry = serde_json::Map::new();
                    entry.insert("id".into(), json!(format!("@{id}")));
                    entry.insert("role".into(), json!(row.role));
                    entry.insert("name".into(), json!(row.name));
                    entry.insert(
                        "point".into(),
                        json!([scope.offset[0] + row.point[0], scope.offset[1] + row.point[1]]),
                    );
                    if let Some(v) = &row.value {
                        entry.insert("value".into(), json!(v));
                    }
                    if let Some(c) = row.checked {
                        entry.insert("checked".into(), json!(c));
                    }
                    if row.focused == Some(true) {
                        entry.insert("focused".into(), json!(true));
                    }
                    if let Some([bx, by, bw, bh]) = row.bounds {
                        entry.insert(
                            "bounds".into(),
                            json!([
                                (scope.offset[0] + bx as f64).round() as i32,
                                (scope.offset[1] + by as f64).round() as i32,
                                bw,
                                bh
                            ]),
                        );
                    }
                    elements.push(Value::Object(entry));
                characters+=length;
                }
                // Ordinary children get one shared window after the main
                // projection, including its final canonical-reference budget.
                // Descendants and siblings must not renew that window.
                let frame_deadline=shared_child_deadline(&mut frame_deadline,tokio::time::Instant::now());
                let mut children=Vec::new();
                for (index,child) in capture.frames.iter().enumerate() {
                    if stopped.is_some_and(|order|child.order>=order) {continue;}
                    if !child.size.iter().all(|n|n.is_finite()&&*n>0.0) {continue;}
                    let Some(clip)=child_clip(child.rect,capture.clip) else {continue};
                    let resolved=async {
                        let node=&owners[index];
                        let backend=node.backend_node_id.ok_or_else(||failed("iframe lacks its backend identity"))?;
                        self.resolve_frame(&scope.frame,backend,node.frame_id.as_deref(),&catalog).await
                    };
                    let frame=tokio::select! {biased;
                        ()=call.cancellation.cancelled()=>return Err(self.read_effect()?.interrupted("Visible DOM read cancelled")),
                        result=tokio::time::timeout_at(frame_deadline,resolved)=>match result {
                            Ok(Ok(frame))=>frame,Ok(Err(ToolError::Failed(_)))|Err(_)=>continue,
                            Ok(Err(error))=>return Err(error),
                        },
                    };
                    if scope.used.contains(&frame) {continue;}
                    let mut used=scope.used.clone();used.push(frame.clone());
                    children.push(Scope{frame,used,clip:Some(clip),offset:[scope.offset[0]+child.rect[0],scope.offset[1]+child.rect[1]]});
                }
                pending.extend(children.into_iter().rev());
            }
            proof.check_current(self).await?;
            if self.document()!=document {return Err(failed("document changed during visible DOM snapshot"));}
            Ok(Value::Array(elements))
        }.await;
        resources.cleanup(self).await;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_script_embeds_expression_safe_helpers() {
        assert!(
            !include_str!("cua_dom.js").trim_end().ends_with(';'),
            "cua_dom.js must be an expression-safe function declaration without a trailing semicolon"
        );
        assert!(
            !include_str!("protected-input.js").trim_end().ends_with(';'),
            "protected-input.js must be an expression-safe function declaration without a trailing semicolon"
        );
        assert!(SNAPSHOT.starts_with("function(request){return ("));
        assert!(SNAPSHOT.ends_with(");}"));
    }
}
