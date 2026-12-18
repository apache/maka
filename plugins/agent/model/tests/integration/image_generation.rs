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

use crate::http_request;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use maka_model::ProviderAuth;
use maka_model::image_generation::{
    AspectRatio, ImageBackground, ImageGenerationError, ImageGenerationRequest, ImageInputBytes,
    ImageQuality, generate,
};
use maka_providers::image_generation::ImageWire;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

const PNG_1X1: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D', b'R',
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0a, b'I', b'D', b'A', b'T', 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xae,
    0x42, 0x60, 0x82,
];

fn png_b64() -> String {
    STANDARD.encode(PNG_1X1)
}

async fn serve_once(
    status: &str,
    content_type: &str,
    reply_body: Vec<u8>,
) -> (String, tokio::task::JoinHandle<(String, Vec<u8>)>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let status = status.to_owned();
    let content_type = content_type.to_owned();
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let captured = http_request(&mut socket).await;
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            reply_body.len()
        );
        socket.write_all(head.as_bytes()).await.unwrap();
        socket.write_all(&reply_body).await.unwrap();
        captured
    });
    (format!("http://{addr}"), handle)
}

#[tokio::test]
async fn codex_images_uses_json_edits_and_codex_headers() {
    let reply = serde_json::to_vec(&json!({
        "created": 1,
        "data": [{ "b64_json": png_b64(), "revised_prompt": "refined" }]
    }))
    .unwrap();
    let (base_url, server) = serve_once("200 OK", "application/json", reply).await;

    let req = ImageGenerationRequest {
        wire: ImageWire::CodexImages,
        base_url,
        model: "gpt-image-2".into(),
        auth: Some(ProviderAuth::RequestHeaders(BTreeMap::from([
            ("authorization".into(), "Bearer sub-token".into()),
            ("chatgpt-account-id".into(), "acct-1".into()),
        ]))),
        headers: BTreeMap::new(),
        network: Default::default(),
        prompt: "make it green".into(),
        reference_images: vec![ImageInputBytes {
            bytes: PNG_1X1.to_vec(),
            mime_type: "image/png".into(),
        }],
        mask: None,
        aspect_ratio: Some(AspectRatio::Landscape3x2),
        quality: Some(ImageQuality::Low),
        background: Some(ImageBackground::Transparent),
    };
    let out = generate(&req, &CancellationToken::new()).await.unwrap();
    assert_eq!(out.images.len(), 1);
    assert_eq!(out.images[0].width, 1);
    assert_eq!(out.images[0].height, 1);
    assert_eq!(out.images[0].mime_type, "image/png");
    assert_eq!(out.images[0].revised_prompt.as_deref(), Some("refined"));

    let (head, body) = server.await.unwrap();
    assert!(head.starts_with("POST /images/edits HTTP/1.1"));
    let lower_head = head.to_ascii_lowercase();
    assert!(lower_head.contains("content-type: application/json"));
    assert!(lower_head.contains("x-codex-imagegen-request-id:"));
    assert!(lower_head.contains("x-codex-image-turn-id:"));
    let json_body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json_body["model"], "gpt-image-2");
    assert_eq!(json_body["size"], "1536x1024");
    assert_eq!(json_body["quality"], "low");
    assert_eq!(json_body["background"], "transparent");
    assert!(
        json_body["images"][0]["image_url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
}

#[tokio::test]
async fn openai_images_omits_response_format_for_gpt_image_and_sends_multipart_for_edits() {
    let reply = serde_json::to_vec(&json!({
        "created": 1,
        "data": [{ "b64_json": png_b64() }]
    }))
    .unwrap();
    let (base_url, server) = serve_once("200 OK", "application/json", reply.clone()).await;
    let gen_req = ImageGenerationRequest {
        wire: ImageWire::OpenAiImages,
        base_url,
        model: "codex/gpt-image-2".into(),
        auth: None,
        headers: BTreeMap::new(),
        network: Default::default(),
        prompt: "red apple".into(),
        reference_images: vec![],
        mask: None,
        aspect_ratio: Some(AspectRatio::Square),
        quality: Some(ImageQuality::Medium),
        background: None,
    };
    generate(&gen_req, &CancellationToken::new()).await.unwrap();
    let (head, body) = server.await.unwrap();
    assert!(head.starts_with("POST /images/generations HTTP/1.1"));
    let json_body: Value = serde_json::from_slice(&body).unwrap();
    assert!(json_body.get("response_format").is_none());
    assert_eq!(json_body["size"], "1024x1024");

    let (edit_url, edit_server) = serve_once("200 OK", "application/json", reply).await;
    let edit_req = ImageGenerationRequest {
        base_url: edit_url,
        reference_images: vec![ImageInputBytes {
            bytes: PNG_1X1.to_vec(),
            mime_type: "image/png".into(),
        }],
        ..gen_req
    };
    generate(&edit_req, &CancellationToken::new())
        .await
        .unwrap();
    let (head, body) = edit_server.await.unwrap();
    assert!(head.starts_with("POST /images/edits HTTP/1.1"));
    assert!(head.to_ascii_lowercase().contains("multipart/form-data"));
    let body_str = String::from_utf8_lossy(&body);
    assert!(body_str.contains("name=\"model\""));
    assert!(body_str.contains("name=\"image\""));
}

#[tokio::test]
async fn openrouter_images_and_chat_modalities_and_url_download_strip_auth() {
    let (cdn_url, cdn_server) = serve_once("200 OK", "image/png", PNG_1X1.to_vec()).await;
    let reply = serde_json::to_vec(&json!({
        "data": [{ "url": format!("{cdn_url}/generated.png") }]
    }))
    .unwrap();
    let (api_url, api_server) = serve_once("200 OK", "application/json", reply).await;

    let req = ImageGenerationRequest {
        wire: ImageWire::OpenRouterImages,
        base_url: api_url,
        model: "black-forest-labs/flux.2-pro".into(),
        auth: Some(ProviderAuth::ApiKey("sk-secret-key".into())),
        headers: BTreeMap::new(),
        network: Default::default(),
        prompt: "sunset".into(),
        reference_images: vec![ImageInputBytes {
            bytes: PNG_1X1.to_vec(),
            mime_type: "image/png".into(),
        }],
        mask: None,
        aspect_ratio: Some(AspectRatio::Landscape16x9),
        quality: None,
        background: None,
    };
    let out = generate(&req, &CancellationToken::new()).await.unwrap();
    assert_eq!(out.images.len(), 1);
    let (api_head, api_body) = api_server.await.unwrap();
    assert!(api_head.starts_with("POST /images HTTP/1.1"));
    assert!(
        api_head
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-secret-key")
    );
    let json_body: Value = serde_json::from_slice(&api_body).unwrap();
    assert_eq!(json_body["aspect_ratio"], "16:9");
    assert!(json_body["input_references"][0]["image_url"]["url"].is_string());

    let (cdn_head, _) = cdn_server.await.unwrap();
    assert!(!cdn_head.to_ascii_lowercase().contains("authorization:"));

    let chat_reply = serde_json::to_vec(&json!({
        "choices": [{
            "message": {
                "content": "Here is your image",
                "images": [{ "image_url": { "url": format!("data:image/png;base64,{}", png_b64()) } }]
            }
        }]
    }))
    .unwrap();
    let (chat_url, chat_server) = serve_once("200 OK", "application/json", chat_reply).await;
    let chat_req = ImageGenerationRequest {
        wire: ImageWire::OpenRouterChat,
        base_url: chat_url,
        model: "google/gemini-3-pro-image".into(),
        auth: Some(ProviderAuth::ApiKey("sk-or".into())),
        headers: BTreeMap::new(),
        network: Default::default(),
        prompt: "draw a cat".into(),
        reference_images: vec![],
        mask: None,
        aspect_ratio: Some(AspectRatio::Square),
        quality: None,
        background: None,
    };
    let chat_out = generate(&chat_req, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(chat_out.images.len(), 1);
    assert_eq!(chat_out.text.as_deref(), Some("Here is your image"));
    let (chat_head, chat_body) = chat_server.await.unwrap();
    assert!(chat_head.starts_with("POST /chat/completions HTTP/1.1"));
    let chat_json: Value = serde_json::from_slice(&chat_body).unwrap();
    assert_eq!(chat_json["modalities"], json!(["image", "text"]));
    assert_eq!(chat_json["image_config"]["aspect_ratio"], "1:1");

    let mask_err = generate(
        &ImageGenerationRequest {
            mask: Some(ImageInputBytes {
                bytes: PNG_1X1.to_vec(),
                mime_type: "image/png".into(),
            }),
            reference_images: vec![ImageInputBytes {
                bytes: PNG_1X1.to_vec(),
                mime_type: "image/png".into(),
            }],
            ..chat_req
        },
        &CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert!(matches!(mask_err, ImageGenerationError::Invalid(_)));
}

#[tokio::test]
async fn gpt_image_2_preserves_custom_ratios_and_fixed_models_reject_unsupported() {
    let reply = serde_json::to_vec(&json!({
        "created": 1,
        "data": [{ "b64_json": png_b64() }]
    }))
    .unwrap();
    let (url, server) = serve_once("200 OK", "application/json", reply).await;
    let req = ImageGenerationRequest {
        wire: ImageWire::OpenAiImages,
        base_url: url,
        model: "gpt-image-2".into(),
        auth: Some(ProviderAuth::ApiKey("sk-test".into())),
        headers: BTreeMap::new(),
        network: Default::default(),
        prompt: "wide mountain panorama".into(),
        reference_images: vec![],
        mask: None,
        aspect_ratio: Some(AspectRatio::Landscape16x9),
        quality: Some(ImageQuality::High),
        background: Some(ImageBackground::Opaque),
    };
    generate(&req, &CancellationToken::new()).await.unwrap();
    let (_, body) = server.await.unwrap();
    let json_body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json_body["size"], "1536x864");

    // Fixed-size gpt-image-1.5 rejects 16:9 instead of silently distorting to 3:2.
    let err = generate(
        &ImageGenerationRequest {
            model: "gpt-image-1.5".into(),
            base_url: "http://127.0.0.1:1".into(),
            ..req
        },
        &CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, ImageGenerationError::Invalid(_)));
}

#[tokio::test]
async fn dalle_filters_incompatible_params_and_xai_distinguishes_single_vs_multi_edit() {
    let reply = serde_json::to_vec(&json!({
        "created": 1,
        "data": [{ "b64_json": png_b64() }]
    }))
    .unwrap();

    // dall-e-3 maps high -> hd, omits background, and requests b64_json.
    let (dalle_url, dalle_server) = serve_once("200 OK", "application/json", reply.clone()).await;
    let dalle_req = ImageGenerationRequest {
        wire: ImageWire::OpenAiImages,
        base_url: dalle_url,
        model: "dall-e-3".into(),
        auth: Some(ProviderAuth::ApiKey("sk-test".into())),
        headers: BTreeMap::new(),
        network: Default::default(),
        prompt: "studio portrait".into(),
        reference_images: vec![],
        mask: None,
        aspect_ratio: Some(AspectRatio::Landscape16x9),
        quality: Some(ImageQuality::High),
        background: Some(ImageBackground::Transparent),
    };
    generate(&dalle_req, &CancellationToken::new())
        .await
        .unwrap();
    let (_, dalle_body) = dalle_server.await.unwrap();
    let dalle_json: Value = serde_json::from_slice(&dalle_body).unwrap();
    assert_eq!(dalle_json["size"], "1792x1024");
    assert_eq!(dalle_json["quality"], "hd");
    assert!(dalle_json.get("background").is_none());
    assert_eq!(dalle_json["response_format"], "b64_json");

    // xAI single-image edit sends singular "image" object; multi-image sends "images" array.
    let (xai_single_url, xai_single_server) =
        serve_once("200 OK", "application/json", reply.clone()).await;
    let single_img = ImageInputBytes {
        bytes: PNG_1X1.to_vec(),
        mime_type: "image/png".into(),
    };
    let xai_single_req = ImageGenerationRequest {
        wire: ImageWire::XaiImages,
        base_url: xai_single_url,
        model: "grok-imagine-image-2.0".into(),
        auth: Some(ProviderAuth::ApiKey("xai-test".into())),
        headers: BTreeMap::new(),
        network: Default::default(),
        prompt: "make it snow".into(),
        reference_images: vec![single_img.clone()],
        mask: None,
        aspect_ratio: Some(AspectRatio::Landscape16x9),
        quality: None,
        background: None,
    };
    generate(&xai_single_req, &CancellationToken::new())
        .await
        .unwrap();
    let (single_head, single_body) = xai_single_server.await.unwrap();
    assert!(single_head.starts_with("POST /images/edits HTTP/1.1"));
    let single_json: Value = serde_json::from_slice(&single_body).unwrap();
    assert!(single_json["image"]["url"].is_string());
    assert!(single_json.get("images").is_none());

    let (xai_multi_url, xai_multi_server) = serve_once("200 OK", "application/json", reply).await;
    let xai_multi_req = ImageGenerationRequest {
        base_url: xai_multi_url,
        reference_images: vec![single_img.clone(), single_img],
        ..xai_single_req
    };
    generate(&xai_multi_req, &CancellationToken::new())
        .await
        .unwrap();
    let (_, multi_body) = xai_multi_server.await.unwrap();
    let multi_json: Value = serde_json::from_slice(&multi_body).unwrap();
    assert_eq!(multi_json["images"].as_array().unwrap().len(), 2);
    assert!(multi_json.get("image").is_none());
}
