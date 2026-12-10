//! Dialog con "Models" của provider dialog — bề mặt **fragment htmx** của
//! HYP-429/T2 (HYP-431).
//!
//! `tests/provider_active_models.rs` đã phủ bề mặt JSON của T1. File này phủ
//! thứ operator thật sự nhìn thấy: fragment `providers/active_models.html`
//! (danh sách rỗng, add, trùng → lỗi, toggle, gỡ), dropdown lấy từ
//! `GET {base_url}/models` của upstream, và đường nhập tay khi upstream không
//! trả được `/models`.
//!
//! Mọi route ở đây trả **200 + fragment** kể cả khi thao tác thất bại: htmx
//! không swap câu trả lời khác 2xx, nên lỗi phải đi trong chính markup (cùng
//! hợp đồng với grid và key card). Hai ngoại lệ có chủ đích: provider không
//! tồn tại/đã archive ⇒ `404`, thiếu CSRF ⇒ `403`, thiếu session ⇒ `302 /login`.

mod common;

use common::*;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const UPSTREAM_KEY: &str = "sk-active-dialog-FIXTURE-77c1";

/// Payload `/models` tối thiểu nhưng đủ để kiểm cả ba thứ dropdown in ra:
/// id, ngữ cảnh, giá — và một model chỉ nói `/messages` (phải bị loại).
const CATALOGUE: &str = r#"{
  "object": "list",
  "data": [
    {"id": "deepseek-chat", "name": "DeepSeek Chat", "context_length": 64000,
     "pricing": {"prompt": "0.0000002", "completion": "0.0000008"}},
    {"id": "deepseek-reasoner", "name": "DeepSeek Reasoner", "context_length": 64000,
     "pricing": {"prompt": "0.0000005", "completion": "0.000002"}},
    {"id": "anthropic/claude", "name": "Claude", "supported_endpoints": ["/messages"],
     "pricing": {"prompt": "0", "completion": "0"}}
  ]
}"#;

async fn provider_with_catalogue(
    harness: &Harness,
    browser: &mut Browser,
    name: &str,
) -> (i64, MockServer) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_string(CATALOGUE))
        .mount(&server)
        .await;
    let id = harness
        .create_provider(browser, name, &format!("{}/v1", server.uri()), UPSTREAM_KEY)
        .await;
    (id, server)
}

/// Provider trỏ vào một upstream **không** phục vụ `/models` (401), đúng AC
/// "provider không trả /models thì admin không bị kẹt".
async fn provider_without_catalogue(
    harness: &Harness,
    browser: &mut Browser,
    name: &str,
) -> (i64, MockServer) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let id = harness
        .create_provider(browser, name, &format!("{}/v1", server.uri()), UPSTREAM_KEY)
        .await;
    (id, server)
}

/// Upstream trả **200** nhưng catalogue không dùng được — `data: []`, hoặc chỉ
/// có model không nói `/chat/completions` (bị `supports_chat` loại). Đây là
/// defect D1 của QA HYP-431: `outcome` vẫn là `Ok` nên trước đây form vẫn vẽ
/// `<select required>` rỗng và admin bị kẹt.
async fn provider_with_unusable_catalogue(
    harness: &Harness,
    browser: &mut Browser,
    name: &str,
    body: &str,
) -> (i64, MockServer) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_string(body.to_string()))
        .mount(&server)
        .await;
    let id = harness
        .create_provider(browser, name, &format!("{}/v1", server.uri()), UPSTREAM_KEY)
        .await;
    (id, server)
}

const EMPTY_CATALOGUE: &str = r#"{"object": "list", "data": []}"#;

const ONLY_NON_CHAT_CATALOGUE: &str = r#"{
  "object": "list",
  "data": [
    {"id": "anthropic/claude", "name": "Claude", "supported_endpoints": ["/messages"],
     "pricing": {"prompt": "0", "completion": "0"}}
  ]
}"#;

fn dialog_path(id: i64) -> String {
    format!("/providers/{id}/active-models/dialog")
}

async fn open(browser: &mut Browser, id: i64) -> Reply {
    browser.get(&dialog_path(id)).await
}

async fn open_form(browser: &mut Browser, id: i64) -> Reply {
    browser.get(&format!("{}?form=1", dialog_path(id))).await
}

async fn add(browser: &mut Browser, id: i64, display_name: &str, upstream: &str) -> Reply {
    let csrf = browser.csrf("/providers/new").await;
    browser
        .post_form(
            &dialog_path(id),
            &[
                ("display_name", display_name),
                ("upstream_model", upstream),
                ("_csrf", &csrf),
            ],
        )
        .await
}

async fn post_action(browser: &mut Browser, path: &str) -> Reply {
    let csrf = browser.csrf("/providers/new").await;
    browser.post_form(path, &[("_csrf", &csrf)]).await
}

async fn live_rows(harness: &Harness, id: i64) -> Vec<(String, String, i64)> {
    sqlx::query_as(
        "SELECT upstream_model, display_name, enabled FROM provider_model \
          WHERE provider_id = ?1 AND archived_at IS NULL ORDER BY display_name, id",
    )
    .bind(id)
    .fetch_all(&harness.state.pool)
    .await
    .expect("provider_model rows")
}

#[tokio::test]
async fn the_dialog_is_a_fragment_and_is_empty_before_anything_is_added() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_catalogue(&harness, &mut browser, "pooled").await;

    let reply = open(&mut browser, id).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    // Fragment, không phải trang: không navbar, không <html>.
    assert!(reply
        .body
        .trim_start()
        .starts_with("<dialog id=\"provider-models-dialog\""));
    assert!(!reply.body.contains("<html"));
    assert!(!reply.body.contains("class=\"navbar "));
    // Native <dialog> + data-open-on-swap: app.js mở nó bằng showModal() để vào
    // top layer, đè lên #provider-dialog (sự cố HYP-420).
    assert!(reply.body.contains("data-open-on-swap"));
    assert!(reply.body.contains("data-close-dialog"));
    // Rỗng khi chưa add — và nói rõ là rỗng, không phải bảng trống.
    assert!(reply.body.contains("chưa active model nào"));
    assert!(!reply.body.contains("id=\"provider-active-models-table\""));
    // Form Add chưa mở.
    assert!(!reply.body.contains("id=\"provider-model-form-dialog\""));
}

#[tokio::test]
async fn both_models_dialogs_use_the_modal_shell_and_the_form_sits_in_the_body() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_catalogue(&harness, &mut browser, "pooled").await;

    // HYP-444 (AC-3): khung Bootstrap tiêu chuẩn, và dialog phủ viewport để
    // `.modal-dialog` tự căn giữa + chặn `--bs-modal-width`. `border-0 p-0`
    // trần (không có `w-100 m-0`) chính là kiểu đã làm mất khoảng cách ngoài.
    let list = browser.get("/providers").await.body;
    assert!(
        list.contains("class=\"provider-dialog w-100 m-0 p-0 border-0\""),
        "outer box: {}",
        list
    );
    assert!(!list.contains("provider-dialog border-0 p-0\""));
    let order = |needle: &str| list.find(needle).unwrap_or_else(|| panic!("{needle}"));
    assert!(order("<div class=\"modal-dialog\">") < order("<div class=\"modal-content\">"));
    assert!(order("<div class=\"modal-content\">") < order("<div class=\"modal-header\">"));
    assert!(order("<div class=\"modal-header\">") < order("<div class=\"modal-body"));
    assert!(order("<div class=\"modal-body") < order("<div class=\"modal-footer\">"));
    // Add đi vào footer, không nằm lẫn trong body.
    let footer = &list[order("<div class=\"modal-footer\">")..];
    assert!(footer.contains("data-focus-id=\"active-model-add\""), "{footer}");

    // Form Add: `<form>` **trong** `.modal-body`, nút submit ở `.modal-footer`
    // (ghép bằng thuộc tính `form=`, không phải bằng cách nhét nút vào body).
    let form = open_form(&mut browser, id).await;
    assert!(
        form.body
            .contains("class=\"provider-dialog w-100 m-0 p-0 border-0\""),
        "outer box: {}",
        form.body
    );
    assert!(!form.body.contains("<form class=\"modal-body"));
    let body_at = form
        .body
        .find("<div class=\"modal-body\">")
        .expect("modal body");
    let form_at = form
        .body
        .find("<form id=\"provider-model-add-form\"")
        .expect("form");
    assert!(body_at < form_at, "form nằm trong .modal-body: {}", form.body);
    let footer = form
        .body
        .split("<div class=\"modal-footer\">")
        .nth(1)
        .expect("modal footer");
    assert!(
        footer.contains("form=\"provider-model-add-form\""),
        "submit ở footer, ghép vào form bằng `form=`: {footer}"
    );
    assert!(footer.contains("data-close-dialog"), "nút Huỷ ở footer: {footer}");
}

/// Chỗ đứng rỗng của dialog Models ở trang `/providers`: một mount cho mọi card
/// (HYP-444), để bấm Models trên card không cần mở dialog cấu hình trước.
#[tokio::test]
async fn the_providers_page_mounts_the_models_dialog_once() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_catalogue(&harness, &mut browser, "pooled").await;

    let page = browser.get("/providers").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(
        page.body
            .matches("<dialog id=\"provider-models-dialog\"")
            .count(),
        1,
        "one mount for every card: {}",
        page.body
    );
    // Mount rỗng: nội dung đến bằng htmx, không phải render sẵn.
    assert!(page.body.contains(
        "<dialog id=\"provider-models-dialog\" class=\"provider-dialog\""
    ));
    // Không lồng trong `#provider-dialog-body` — `<dialog>` trong `<dialog>` đang
    // đóng là `display: none`, `showModal()` trên nó sẽ không vẽ gì.
    let body_start = page.body.find("id=\"provider-dialog-body\"").unwrap();
    let body_end = page.body[body_start..].find("</dialog>").unwrap() + body_start;
    assert!(!page.body[body_start..body_end].contains("provider-models-dialog"));

    // Nút trên card trỏ đúng fragment, và fragment trả về chính mount đó.
    let dialog = open(&mut browser, id).await;
    assert!(dialog.body.contains("id=\"provider-models-dialog\""));
}

#[tokio::test]
async fn the_add_form_lists_the_upstream_catalogue_and_marks_already_active_models() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_catalogue(&harness, &mut browser, "pooled").await;

    let reply = open_form(&mut browser, id).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(reply.body.contains("id=\"provider-model-form-dialog\""));
    assert!(
        reply.body.contains("<select"),
        "dropdown model: {}",
        reply.body
    );
    assert!(reply.body.contains("value=\"deepseek-chat\""));
    assert!(reply.body.contains("value=\"deepseek-reasoner\""));
    // Model chỉ nói /messages không gọi được qua chat ⇒ không được chọn.
    assert!(!reply.body.contains("anthropic/claude"));
    // Ngữ cảnh/giá lấy từ cùng payload đó.
    assert!(reply.body.contains("ctx 64"), "{}", reply.body);

    // Sau khi add, option đó bị khoá (server vẫn chặn trùng ở tầng dưới).
    assert_eq!(
        add(&mut browser, id, "Chat", "deepseek-chat").await.status,
        200
    );
    let again = open_form(&mut browser, id).await;
    let option = again
        .body
        .split("value=\"deepseek-chat\"")
        .nth(1)
        .expect("option deepseek-chat");
    assert!(
        option.trim_start().starts_with("disabled"),
        "model đã active phải bị khoá: {option}"
    );
}

#[tokio::test]
async fn adding_a_model_shows_it_in_the_list_and_writes_one_row() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_catalogue(&harness, &mut browser, "pooled").await;

    let reply = add(&mut browser, id, "DeepSeek Chat", "deepseek-chat").await;
    // 200 chứ không 201: đây là fragment htmx, không phải API JSON của T1.
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(reply.body.contains("id=\"provider-active-models-table\""));
    assert!(reply.body.contains("DeepSeek Chat"));
    assert!(reply.body.contains("deepseek-chat"));
    assert!(reply.body.contains("Đã active model"));
    // Add xong thì form đóng lại.
    assert!(!reply.body.contains("id=\"provider-model-form-dialog\""));

    assert_eq!(
        live_rows(&harness, id).await,
        vec![("deepseek-chat".to_string(), "DeepSeek Chat".to_string(), 1)]
    );

    // Danh sách đọc lại từ DB, không phải markup được patch.
    let list = open(&mut browser, id).await;
    assert!(list.body.contains("DeepSeek Chat"));
    assert!(!list.body.contains("chưa active model nào"));
}

#[tokio::test]
async fn a_duplicate_or_empty_add_keeps_the_form_open_with_the_reason() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_catalogue(&harness, &mut browser, "pooled").await;

    assert_eq!(
        add(&mut browser, id, "Chat", "deepseek-chat").await.status,
        200
    );

    let duplicate = add(&mut browser, id, "Tên khác", "deepseek-chat").await;
    // Vẫn 200 (htmx chỉ swap 2xx) nhưng mang lý do trong markup.
    assert_eq!(duplicate.status, 200, "{}", duplicate.body);
    assert!(duplicate.body.contains("alert-danger"));
    assert!(duplicate.body.contains("đã active model"));
    // Form còn mở và **giữ nguyên** tên admin vừa nhập.
    assert!(duplicate.body.contains("id=\"provider-model-form-dialog\""));
    assert!(duplicate.body.contains("value=\"Tên khác\""));
    assert_eq!(live_rows(&harness, id).await.len(), 1, "không ghi trùng");

    let empty = add(&mut browser, id, "   ", "deepseek-chat-2").await;
    assert_eq!(empty.status, 200, "{}", empty.body);
    assert!(empty.body.contains("Tên hiển thị không được để trống."));
    assert!(empty.body.contains("id=\"provider-model-form-dialog\""));
    assert_eq!(live_rows(&harness, id).await.len(), 1);
}

#[tokio::test]
async fn toggling_and_archiving_answer_with_the_refreshed_dialog() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_catalogue(&harness, &mut browser, "pooled").await;
    assert_eq!(
        add(&mut browser, id, "Chat", "deepseek-chat").await.status,
        200
    );

    let model_id: i64 = sqlx::query_scalar(
        "SELECT id FROM provider_model WHERE provider_id = ?1 AND archived_at IS NULL",
    )
    .bind(id)
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();

    let off = post_action(
        &mut browser,
        &format!("{}/{model_id}/toggle", dialog_path(id)),
    )
    .await;
    assert_eq!(off.status, 200, "{}", off.body);
    assert!(off.body.contains("Đã tắt model"));
    assert_eq!(live_rows(&harness, id).await[0].2, 0);

    let on = post_action(
        &mut browser,
        &format!("{}/{model_id}/toggle", dialog_path(id)),
    )
    .await;
    assert_eq!(on.status, 200);
    assert!(on.body.contains("Đã bật lại model"));
    assert_eq!(live_rows(&harness, id).await[0].2, 1);

    let archived = post_action(
        &mut browser,
        &format!("{}/{model_id}/archive", dialog_path(id)),
    )
    .await;
    assert_eq!(archived.status, 200, "{}", archived.body);
    assert!(archived.body.contains("Đã gỡ model"));
    assert!(archived.body.contains("chưa active model nào"));
    assert!(live_rows(&harness, id).await.is_empty());

    // Gỡ lần nữa không phải im lặng: lý do nằm trong fragment.
    let twice = post_action(
        &mut browser,
        &format!("{}/{model_id}/archive", dialog_path(id)),
    )
    .await;
    assert_eq!(twice.status, 200, "{}", twice.body);
    assert!(twice.body.contains("alert-danger"));
}

#[tokio::test]
async fn a_provider_that_cannot_serve_models_falls_back_to_manual_input() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_without_catalogue(&harness, &mut browser, "silent").await;

    let form = open_form(&mut browser, id).await;
    assert_eq!(form.status, 200, "{}", form.body);
    // Không dropdown, có thông báo rõ và đường nhập tay — admin không bị kẹt.
    assert!(!form.body.contains("<select"));
    assert!(form.body.contains("không trả được danh sách model"));
    assert!(form.body.contains("name=\"upstream_model\""));
    assert!(form.body.contains("unauthorized"), "{}", form.body);

    // Nhập tay vẫn lưu được.
    let added = add(&mut browser, id, "Chat nhập tay", "deepseek-chat").await;
    assert_eq!(added.status, 200, "{}", added.body);
    assert!(added.body.contains("Chat nhập tay"));
    assert_eq!(live_rows(&harness, id).await.len(), 1);
}

#[tokio::test]
async fn a_200_with_no_usable_model_also_falls_back_to_manual_input() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    for (name, payload) in [
        ("empty-list", EMPTY_CATALOGUE),
        ("only-non-chat", ONLY_NON_CHAT_CATALOGUE),
    ] {
        let (id, _server) =
            provider_with_unusable_catalogue(&harness, &mut browser, name, payload).await;

        let form = open_form(&mut browser, id).await;
        assert_eq!(form.status, 200, "{}", form.body);
        // Không `<select required>` rỗng (ngõ cụt), mà là thông báo + ô nhập tay.
        assert!(
            !form.body.contains("<select"),
            "{name}: dropdown rỗng là ngõ cụt — {}",
            form.body
        );
        assert!(
            form.body.contains("id=\"active_model_upstream_manual\""),
            "{name}: thiếu ô nhập tay — {}",
            form.body
        );
        assert!(
            form.body.contains("danh sách model rỗng"),
            "{name}: thiếu thông báo rõ — {}",
            form.body
        );
        assert!(
            form.body.contains("0 model chat dùng được"),
            "{name}: thiếu lý do — {}",
            form.body
        );

        // Add hỏng (tên hiển thị rỗng) phải trả lại form **kèm** ô nhập tay, không
        // quay về dropdown rỗng (QA D1: POST trả 200 + lỗi mà vẫn không có đường
        // nhập tay là ngõ cụt).
        let failed = add(&mut browser, id, "   ", "deepseek-chat-2").await;
        assert_eq!(failed.status, 200, "{}", failed.body);
        assert!(
            failed.body.contains("id=\"active_model_upstream_manual\""),
            "{name}: sau lỗi vẫn phải còn ô nhập tay — {}",
            failed.body
        );
        assert!(!failed.body.contains("<select"), "{name}");
        assert!(live_rows(&harness, id).await.is_empty(), "{name}");

        // Và nhập tay vẫn lưu được — admin không bị kẹt.
        let added = add(&mut browser, id, "Chat nhập tay", "deepseek-chat").await;
        assert_eq!(added.status, 200, "{}", added.body);
        assert_eq!(live_rows(&harness, id).await.len(), 1, "{name}");
    }
}

#[tokio::test]
async fn an_unknown_provider_is_a_404_and_writes_need_csrf_and_a_session() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_catalogue(&harness, &mut browser, "pooled").await;

    assert_eq!(open(&mut browser, 999_999).await.status, 404);
    assert_eq!(open_form(&mut browser, 999_999).await.status, 404);

    let no_csrf = browser
        .post_form(
            &dialog_path(id),
            &[
                ("display_name", "Chat"),
                ("upstream_model", "deepseek-chat"),
                ("_csrf", ""),
            ],
        )
        .await;
    assert_eq!(no_csrf.status, 403, "{}", no_csrf.body);
    assert!(live_rows(&harness, id).await.is_empty());

    let mut anonymous = harness.client();
    let redirect = anonymous.get(&dialog_path(id)).await;
    assert_eq!(redirect.status, 302);
    assert_eq!(redirect.location.as_deref(), Some("/login"));
}

#[tokio::test]
async fn no_fragment_ever_carries_a_key_or_ciphertext() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_catalogue(&harness, &mut browser, "pooled").await;
    assert_eq!(
        add(&mut browser, id, "Chat", "deepseek-chat").await.status,
        200
    );

    // Fragment của dialog Models: không có cột key nào, không có header xác thực.
    for body in [
        open(&mut browser, id).await.body,
        open_form(&mut browser, id).await.body,
    ] {
        assert!(!body.contains(UPSTREAM_KEY), "plaintext key in markup");
        assert!(!body.contains("FIXTURE"), "key fragment in markup");
        assert!(!body.contains("api_key"), "a key column name in markup");
        assert!(
            !body.contains("Authorization"),
            "a credential header in markup"
        );
        assert!(!body.contains("cipher"), "a ciphertext column in markup");
    }

    // Cả dialog provider (có form thêm key) cũng không lộ giá trị nào.
    let dialog = browser
        .get(&format!("/providers/dialog?id={id}"))
        .await
        .body;
    assert!(!dialog.contains(UPSTREAM_KEY), "plaintext key in markup");
    assert!(!dialog.contains("FIXTURE"), "key fragment in markup");
}
