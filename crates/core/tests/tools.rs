use std::fs;
use std::path::Path;

use harness_core::tools::{
    EditFileTool, READ_LIMIT, READ_MAX_LINE_LENGTH, ReadFileTool, WriteFileTool,
};
use harness_core::{Tool as _, ToolContext, ToolOutput, ToolSpec, ToolStatus};
use serde_json::{Value, json};
use tempfile::TempDir;

fn workspace() -> TempDir {
    tempfile::tempdir().expect("create temp workspace")
}

fn tool_context(root: &TempDir) -> ToolContext {
    ToolContext::new(root.path())
}

fn expect_success(output: ToolOutput) -> String {
    assert_eq!(
        output.status,
        ToolStatus::Success,
        "unexpected tool error: {}",
        output.content
    );
    output.content
}

fn expect_error(output: ToolOutput) -> String {
    assert_eq!(
        output.status,
        ToolStatus::Error,
        "unexpected tool success: {}",
        output.content
    );
    output.content
}

fn absolute_arg(path: &Path) -> String {
    path.to_str().expect("utf8 path").to_owned()
}

fn canonical_path(path: &Path) -> String {
    fs::canonicalize(path)
        .expect("canonical path")
        .display()
        .to_string()
}

fn read_envelope(path: &str, body: &str) -> String {
    format!("<path>{path}</path>\n<type>file</type>\n<content>\n{body}\n</content>")
}

fn write_envelope(path: &str, verb: &str) -> String {
    format!("<path>{path}</path>\n<type>file</type>\n<content>\n{verb} file\n</content>")
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).expect("create symlink");
}

fn assert_schema(spec: &ToolSpec, expected_properties: &[&str], expected_required: &[&str]) {
    let schema = spec.schema.as_object().expect("schema object");
    assert_eq!(
        schema.get("type").and_then(Value::as_str),
        Some("object"),
        "{} schema type",
        spec.name
    );
    assert_eq!(
        schema.get("additionalProperties").and_then(Value::as_bool),
        Some(false),
        "{} schema additionalProperties",
        spec.name
    );
    let properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .expect("schema properties");
    for name in expected_properties {
        let property = properties
            .get(*name)
            .and_then(Value::as_object)
            .expect("property schema");
        assert!(
            property.get("type").and_then(Value::as_str).is_some(),
            "{} property `{name}` must declare a type",
            spec.name
        );
    }
    assert_eq!(
        properties.len(),
        expected_properties.len(),
        "{} property count",
        spec.name
    );
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .expect("schema required")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(required, expected_required, "{} required", spec.name);
}

#[test]
fn tool_specs_expose_dsh_compatible_names_and_strict_schemas() {
    let read_spec = ReadFileTool.spec();
    let write_spec = WriteFileTool.spec();
    let edit_spec = EditFileTool.spec();

    assert_eq!(read_spec.name, "read");
    assert_schema(
        &read_spec,
        &["file_path", "offset", "limit"],
        &["file_path"],
    );
    assert_eq!(write_spec.name, "write");
    assert_schema(
        &write_spec,
        &["file_path", "content"],
        &["file_path", "content"],
    );
    assert_eq!(edit_spec.name, "edit");
    assert_schema(
        &edit_spec,
        &["file_path", "old_string", "new_string", "replace_all"],
        &["file_path", "old_string", "new_string"],
    );
    for spec in [&read_spec, &write_spec, &edit_spec] {
        assert!(!spec.description.is_empty(), "{} description", spec.name);
    }
}

#[tokio::test]
async fn read_returns_envelopes_numbered_lines_and_supports_offset_limit() {
    let root = workspace();
    let file = root.path().join("notes.txt");
    fs::write(&file, "alpha\nbeta\ngamma\ndelta\n").expect("write notes");
    fs::write(root.path().join("solo.txt"), "solo").expect("write solo");
    let display = canonical_path(&file);
    let context = tool_context(&root);
    let tool = ReadFileTool;

    let full = expect_success(tool.call(&context, json!({"file_path": "notes.txt"})).await);
    assert_eq!(
        full,
        read_envelope(
            &display,
            "1: alpha\n2: beta\n3: gamma\n4: delta\n\n(End of file - total 4 lines)"
        )
    );

    let middle = expect_success(
        tool.call(
            &context,
            json!({"file_path": "notes.txt", "offset": 2, "limit": 2}),
        )
        .await,
    );
    assert_eq!(
        middle,
        read_envelope(
            &display,
            "2: beta\n3: gamma\n\n(Showing lines 2-3 of 4. Use offset=4 to continue.)"
        )
    );

    let tail = expect_success(
        tool.call(&context, json!({"file_path": "notes.txt", "offset": 3}))
            .await,
    );
    assert_eq!(
        tail,
        read_envelope(
            &display,
            "3: gamma\n4: delta\n\n(End of file - total 4 lines)"
        )
    );

    let last = expect_success(
        tool.call(
            &context,
            json!({"file_path": "notes.txt", "offset": 4, "limit": 10}),
        )
        .await,
    );
    assert_eq!(
        last,
        read_envelope(&display, "4: delta\n\n(End of file - total 4 lines)")
    );

    let beyond = expect_error(
        tool.call(&context, json!({"file_path": "notes.txt", "offset": 5}))
            .await,
    );
    assert!(
        beyond.contains(&format!(
            "offset 5 is out of range for \"{display}\" (4 lines)"
        )),
        "{beyond}"
    );

    let solo = expect_success(tool.call(&context, json!({"file_path": "solo.txt"})).await);
    assert_eq!(
        solo,
        read_envelope(
            &canonical_path(&root.path().join("solo.txt")),
            "1: solo\n\n(End of file - total 1 lines)"
        )
    );
}

#[tokio::test]
async fn read_empty_file_and_long_lines_report_dsh_footers() {
    let root = workspace();
    fs::write(root.path().join("empty.txt"), "").expect("write empty");
    fs::write(root.path().join("long.txt"), "a".repeat(2005)).expect("write long");
    let context = tool_context(&root);
    let tool = ReadFileTool;

    let empty = expect_success(tool.call(&context, json!({"file_path": "empty.txt"})).await);
    assert_eq!(
        empty,
        read_envelope(
            &canonical_path(&root.path().join("empty.txt")),
            "(End of file - total 0 lines)"
        )
    );
    let empty_offset = expect_error(
        tool.call(&context, json!({"file_path": "empty.txt", "offset": 2}))
            .await,
    );
    assert!(empty_offset.contains("out of range"), "{empty_offset}");

    let long = expect_success(tool.call(&context, json!({"file_path": "long.txt"})).await);
    let truncated = format!(
        "1: {}... (line truncated to {READ_MAX_LINE_LENGTH} chars)",
        "a".repeat(READ_MAX_LINE_LENGTH)
    );
    assert_eq!(
        long,
        read_envelope(
            &canonical_path(&root.path().join("long.txt")),
            &format!("{truncated}\n\n(End of file - total 1 lines)")
        )
    );
}

#[tokio::test]
async fn read_caps_output_bytes_and_reports_continuation_offset() {
    let root = workspace();
    let file = root.path().join("big.txt");
    let line = "x".repeat(1000);
    fs::write(&file, format!("{line}\n").repeat(100)).expect("write big");
    let context = tool_context(&root);
    let tool = ReadFileTool;

    let output = expect_success(
        tool.call(
            &context,
            json!({"file_path": "big.txt", "limit": READ_LIMIT}),
        )
        .await,
    );
    assert!(output.contains("1: "), "{output}");
    assert!(output.contains("51: "), "{output}");
    assert!(!output.contains("52: "), "{output}");
    assert!(
        output.contains("(Output capped. Showing lines 1-51. Use offset=52 to continue.)"),
        "{output}"
    );
}

#[tokio::test]
async fn read_accepts_absolute_path_inside_workspace() {
    let root = workspace();
    let file = root.path().join("inside.txt");
    fs::write(&file, "inside\n").expect("write inside");
    let context = tool_context(&root);
    let tool = ReadFileTool;

    let output = expect_success(
        tool.call(&context, json!({"file_path": absolute_arg(&file)}))
            .await,
    );
    assert_eq!(
        output,
        read_envelope(
            &canonical_path(&file),
            "1: inside\n\n(End of file - total 1 lines)"
        )
    );
}

#[tokio::test]
async fn read_errors_on_missing_directory_and_invalid_utf8() {
    let root = workspace();
    fs::create_dir(root.path().join("dir")).expect("create dir");
    fs::write(root.path().join("binary.bin"), [0xff, 0xfe, 0xfd]).expect("write binary");
    let context = tool_context(&root);
    let tool = ReadFileTool;

    let missing = expect_error(
        tool.call(&context, json!({"file_path": "missing.txt"}))
            .await,
    );
    assert!(missing.contains("failed to resolve"), "{missing}");

    let directory = expect_error(tool.call(&context, json!({"file_path": "dir"})).await);
    assert!(directory.contains("is a directory"), "{directory}");

    let binary = expect_error(
        tool.call(&context, json!({"file_path": "binary.bin"}))
            .await,
    );
    assert!(binary.contains("not valid UTF-8"), "{binary}");
}

#[tokio::test]
async fn read_validates_arguments_like_dsh() {
    let root = workspace();
    fs::write(root.path().join("lines.txt"), "a\nb\nc\n").expect("write lines");
    let context = tool_context(&root);
    let tool = ReadFileTool;

    let not_object = expect_error(tool.call(&context, json!("lines.txt")).await);
    assert!(not_object.contains("JSON object"), "{not_object}");

    let missing_path = expect_error(tool.call(&context, json!({})).await);
    assert!(
        missing_path.contains("missing required argument `file_path`"),
        "{missing_path}"
    );

    let blank_path = expect_error(tool.call(&context, json!({"file_path": "   "})).await);
    assert!(
        blank_path.contains("file_path must be a non-empty string"),
        "{blank_path}"
    );

    let wrong_path = expect_error(tool.call(&context, json!({"file_path": 7})).await);
    assert!(wrong_path.contains("must be a string"), "{wrong_path}");

    for bad_offset in [json!(0), json!(-1), json!(1.5), json!("2")] {
        let error = expect_error(
            tool.call(
                &context,
                json!({"file_path": "lines.txt", "offset": bad_offset}),
            )
            .await,
        );
        assert!(
            error.contains("offset must be a positive integer"),
            "{bad_offset}: {error}"
        );
    }

    let zero_limit = expect_error(
        tool.call(&context, json!({"file_path": "lines.txt", "limit": 0}))
            .await,
    );
    assert!(
        zero_limit.contains("limit must be a positive integer"),
        "{zero_limit}"
    );
    let excessive_limit = expect_error(
        tool.call(
            &context,
            json!({"file_path": "lines.txt", "limit": READ_LIMIT + 1}),
        )
        .await,
    );
    assert!(
        excessive_limit.contains(&format!("limit must be less than or equal to {READ_LIMIT}")),
        "{excessive_limit}"
    );

    let unknown = expect_error(
        tool.call(&context, json!({"file_path": "lines.txt", "extra": true}))
            .await,
    );
    assert!(unknown.contains("unknown argument `extra`"), "{unknown}");
}

#[tokio::test]
async fn write_creates_nested_dirs_and_roundtrips_with_read() {
    let root = workspace();
    let context = tool_context(&root);
    let write_tool = WriteFileTool;
    let read_tool = ReadFileTool;
    let nested = root.path().join("nested/deep/note.txt");

    let output = expect_success(
        write_tool
            .call(
                &context,
                json!({"file_path": "nested/deep/note.txt", "content": "hello\nworld\n"}),
            )
            .await,
    );
    let nested_display = canonical_path(&nested);
    assert_eq!(output, write_envelope(&nested_display, "Created"));
    assert_eq!(
        fs::read_to_string(&nested).expect("read nested file"),
        "hello\nworld\n"
    );

    let entries: Vec<_> = fs::read_dir(root.path().join("nested/deep"))
        .expect("read parent dir")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect entries");
    assert_eq!(entries.len(), 1, "atomic write must not leave temp files");
    assert_eq!(entries[0].file_name().to_string_lossy(), "note.txt");

    let read = expect_success(
        read_tool
            .call(&context, json!({"file_path": "nested/deep/note.txt"}))
            .await,
    );
    assert_eq!(
        read,
        read_envelope(
            &nested_display,
            "1: hello\n2: world\n\n(End of file - total 2 lines)"
        )
    );

    let absolute = root.path().join("nested/absolute.txt");
    let output = expect_success(
        write_tool
            .call(
                &context,
                json!({"file_path": absolute_arg(&absolute), "content": "absolute"}),
            )
            .await,
    );
    let absolute_display = canonical_path(&absolute);
    assert_eq!(output, write_envelope(&absolute_display, "Created"));
    assert_eq!(
        fs::read_to_string(&absolute).expect("read absolute file"),
        "absolute"
    );

    let updated = expect_success(
        write_tool
            .call(
                &context,
                json!({"file_path": "nested/deep/note.txt", "content": "replaced"}),
            )
            .await,
    );
    assert_eq!(updated, write_envelope(&nested_display, "Updated"));
    assert_eq!(
        fs::read_to_string(&nested).expect("read overwritten file"),
        "replaced"
    );

    let empty_created = expect_success(
        write_tool
            .call(&context, json!({"file_path": "empty.txt", "content": ""}))
            .await,
    );
    let empty_display = canonical_path(&root.path().join("empty.txt"));
    assert_eq!(empty_created, write_envelope(&empty_display, "Created"));
    assert_eq!(
        fs::read_to_string(root.path().join("empty.txt")).expect("read empty file"),
        ""
    );
}

#[tokio::test]
async fn write_rejects_invalid_arguments_and_directory_targets() {
    let root = workspace();
    fs::create_dir(root.path().join("folder")).expect("create folder");
    let context = tool_context(&root);
    let tool = WriteFileTool;

    let not_object = expect_error(tool.call(&context, json!(["x"])).await);
    assert!(not_object.contains("JSON object"), "{not_object}");

    let missing_content = expect_error(tool.call(&context, json!({"file_path": "a.txt"})).await);
    assert!(
        missing_content.contains("missing required argument `content`"),
        "{missing_content}"
    );

    let wrong_content = expect_error(
        tool.call(&context, json!({"file_path": "a.txt", "content": 5}))
            .await,
    );
    assert!(
        wrong_content.contains("must be a string"),
        "{wrong_content}"
    );

    let unknown = expect_error(
        tool.call(
            &context,
            json!({"file_path": "a.txt", "content": "x", "mode": 1}),
        )
        .await,
    );
    assert!(unknown.contains("unknown argument `mode`"), "{unknown}");

    let blank_path = expect_error(
        tool.call(&context, json!({"file_path": "  ", "content": "x"}))
            .await,
    );
    assert!(
        blank_path.contains("file_path must be a non-empty string"),
        "{blank_path}"
    );

    let directory = expect_error(
        tool.call(&context, json!({"file_path": "folder", "content": "x"}))
            .await,
    );
    assert!(directory.contains("is a directory"), "{directory}");

    let root_itself = expect_error(
        tool.call(&context, json!({"file_path": ".", "content": "x"}))
            .await,
    );
    assert!(root_itself.contains("is a directory"), "{root_itself}");
    assert!(!root.path().join("a.txt").exists());
}

#[tokio::test]
async fn write_rejects_traversal_and_absolute_paths_outside_workspace() {
    let root = workspace();
    let outside = workspace();
    let context = tool_context(&root);
    let tool = WriteFileTool;
    let root_name = root
        .path()
        .file_name()
        .expect("root name")
        .to_string_lossy()
        .into_owned();
    let escaped_name = format!("{root_name}-escaped.txt");
    let traversal = format!("../{escaped_name}");

    let traversal_error = expect_error(
        tool.call(&context, json!({"file_path": traversal, "content": "nope"}))
            .await,
    );
    assert!(traversal_error.contains(".."), "{traversal_error}");
    let escaped_path = root
        .path()
        .parent()
        .expect("root parent")
        .join(&escaped_name);
    assert!(!escaped_path.exists());

    let outside_file = outside.path().join("secret.txt");
    let absolute_error = expect_error(
        tool.call(
            &context,
            json!({"file_path": absolute_arg(&outside_file), "content": "nope"}),
        )
        .await,
    );
    assert!(absolute_error.contains("escapes"), "{absolute_error}");
    assert!(!outside_file.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn write_rejects_symlink_escapes_and_dangling_symlinks() {
    let root = workspace();
    let outside = workspace();
    let context = tool_context(&root);
    let tool = WriteFileTool;
    let outside_file = outside.path().join("secret.txt");
    fs::write(&outside_file, "outside").expect("write outside");

    symlink(outside.path(), &root.path().join("dir-link"));
    let dir_escape = expect_error(
        tool.call(
            &context,
            json!({"file_path": "dir-link/new.txt", "content": "nope"}),
        )
        .await,
    );
    assert!(dir_escape.contains("escapes"), "{dir_escape}");
    assert!(!outside.path().join("new.txt").exists());

    symlink(&outside_file, &root.path().join("file-link.txt"));
    let file_escape = expect_error(
        tool.call(
            &context,
            json!({"file_path": "file-link.txt", "content": "nope"}),
        )
        .await,
    );
    assert!(file_escape.contains("escapes"), "{file_escape}");
    assert_eq!(
        fs::read_to_string(&outside_file).expect("read outside"),
        "outside"
    );

    let dangling_target = outside.path().join("missing-target.txt");
    symlink(&dangling_target, &root.path().join("dangling.txt"));
    let dangling = expect_error(
        tool.call(
            &context,
            json!({"file_path": "dangling.txt", "content": "nope"}),
        )
        .await,
    );
    assert!(dangling.contains("dangling symlink"), "{dangling}");
    assert!(!dangling_target.exists());
}

#[tokio::test]
async fn edit_replaces_unique_match_and_deletes_text() {
    let root = workspace();
    let file = root.path().join("main.rs");
    fs::write(&file, "fn main() {\n    let x = 1;\n}\n").expect("write main");
    let display = canonical_path(&file);
    let context = tool_context(&root);
    let tool = EditFileTool;

    let output = expect_success(
        tool.call(
            &context,
            json!({
                "file_path": "main.rs",
                "old_string": "let x = 1;",
                "new_string": "let x = 2;"
            }),
        )
        .await,
    );
    assert_eq!(
        output,
        format!("The file {display} has been updated successfully.")
    );
    assert_eq!(
        fs::read_to_string(&file).expect("read edited file"),
        "fn main() {\n    let x = 2;\n}\n"
    );

    let deletion = expect_success(
        tool.call(
            &context,
            json!({
                "file_path": absolute_arg(&file),
                "old_string": "    let x = 2;\n",
                "new_string": ""
            }),
        )
        .await,
    );
    assert_eq!(
        deletion,
        format!("The file {display} has been updated successfully.")
    );
    assert_eq!(
        fs::read_to_string(&file).expect("read deleted file"),
        "fn main() {\n}\n"
    );

    let entries: Vec<_> = fs::read_dir(root.path())
        .expect("read root")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect root entries");
    assert_eq!(entries.len(), 1, "atomic edit must not leave temp files");
    assert_eq!(entries[0].file_name().to_string_lossy(), "main.rs");
}

#[tokio::test]
async fn edit_handles_ambiguous_matches_with_and_without_replace_all() {
    let root = workspace();
    let file = root.path().join("dup.txt");
    fs::write(&file, "foo bar foo\n").expect("write dup");
    let display = canonical_path(&file);
    let context = tool_context(&root);
    let tool = EditFileTool;

    let ambiguous = expect_error(
        tool.call(
            &context,
            json!({"file_path": "dup.txt", "old_string": "foo", "new_string": "baz"}),
        )
        .await,
    );
    assert!(ambiguous.contains("matched 2 times"), "{ambiguous}");
    assert_eq!(
        fs::read_to_string(&file).expect("read unchanged file"),
        "foo bar foo\n"
    );

    let replaced = expect_success(
        tool.call(
            &context,
            json!({
                "file_path": "dup.txt",
                "old_string": "foo",
                "new_string": "baz",
                "replace_all": true
            }),
        )
        .await,
    );
    assert_eq!(
        replaced,
        format!("The file {display} has been updated. All occurrences were successfully replaced.")
    );
    assert_eq!(
        fs::read_to_string(&file).expect("read replace_all file"),
        "baz bar baz\n"
    );

    let multiline = expect_success(
        tool.call(
            &context,
            json!({
                "file_path": "dup.txt",
                "old_string": "baz bar baz",
                "new_string": "baz"
            }),
        )
        .await,
    );
    assert_eq!(
        multiline,
        format!("The file {display} has been updated successfully.")
    );
    assert_eq!(
        fs::read_to_string(&file).expect("read multiline file"),
        "baz\n"
    );
}

#[tokio::test]
async fn edit_reports_validation_missing_text_missing_file_and_invalid_arguments() {
    let root = workspace();
    fs::write(root.path().join("note.txt"), "hello\n").expect("write note");
    fs::create_dir(root.path().join("folder")).expect("create folder");
    let context = tool_context(&root);
    let tool = EditFileTool;

    let not_found = expect_error(
        tool.call(
            &context,
            json!({"file_path": "note.txt", "old_string": "absent", "new_string": "x"}),
        )
        .await,
    );
    assert!(not_found.contains("not found"), "{not_found}");

    let empty_old = expect_error(
        tool.call(
            &context,
            json!({"file_path": "note.txt", "old_string": "", "new_string": "x"}),
        )
        .await,
    );
    assert_eq!(empty_old, "old_string must be a non-empty string");

    let same = expect_error(
        tool.call(
            &context,
            json!({"file_path": "note.txt", "old_string": "hello", "new_string": "hello"}),
        )
        .await,
    );
    assert_eq!(same, "old_string and new_string must differ");

    let blank_path = expect_error(
        tool.call(
            &context,
            json!({"file_path": " ", "old_string": "a", "new_string": "b"}),
        )
        .await,
    );
    assert_eq!(blank_path, "file_path must be a non-empty string");

    let missing_file = expect_error(
        tool.call(
            &context,
            json!({"file_path": "missing.txt", "old_string": "a", "new_string": "b"}),
        )
        .await,
    );
    assert!(missing_file.contains("failed to resolve"), "{missing_file}");

    let directory = expect_error(
        tool.call(
            &context,
            json!({"file_path": "folder", "old_string": "a", "new_string": "b"}),
        )
        .await,
    );
    assert!(directory.contains("is a directory"), "{directory}");

    let not_object = expect_error(tool.call(&context, json!(42)).await);
    assert!(not_object.contains("JSON object"), "{not_object}");

    let missing_new = expect_error(
        tool.call(
            &context,
            json!({"file_path": "note.txt", "old_string": "hello"}),
        )
        .await,
    );
    assert!(
        missing_new.contains("missing required argument `new_string`"),
        "{missing_new}"
    );

    let wrong_replace_all = expect_error(
        tool.call(
            &context,
            json!({
                "file_path": "note.txt",
                "old_string": "hello",
                "new_string": "hi",
                "replace_all": "yes"
            }),
        )
        .await,
    );
    assert!(
        wrong_replace_all.contains("must be a boolean"),
        "{wrong_replace_all}"
    );

    let unknown = expect_error(
        tool.call(
            &context,
            json!({
                "file_path": "note.txt",
                "old_string": "hello",
                "new_string": "hi",
                "count": 1
            }),
        )
        .await,
    );
    assert!(unknown.contains("unknown argument `count`"), "{unknown}");
    assert_eq!(
        fs::read_to_string(root.path().join("note.txt")).expect("read note"),
        "hello\n"
    );
}

#[tokio::test]
async fn all_tools_reject_traversal_and_absolute_paths_outside_workspace() {
    let root = workspace();
    let outside = workspace();
    let outside_file = outside.path().join("secret.txt");
    fs::write(&outside_file, "outside").expect("write outside");
    let context = tool_context(&root);
    let read_tool = ReadFileTool;
    let write_tool = WriteFileTool;
    let edit_tool = EditFileTool;
    let outside_arg = absolute_arg(&outside_file);

    let read_traversal = expect_error(
        read_tool
            .call(&context, json!({"file_path": "../secret.txt"}))
            .await,
    );
    assert!(read_traversal.contains(".."), "{read_traversal}");
    let nested_traversal = expect_error(
        read_tool
            .call(&context, json!({"file_path": "nested/../../secret.txt"}))
            .await,
    );
    assert!(nested_traversal.contains(".."), "{nested_traversal}");
    let read_outside = expect_error(
        read_tool
            .call(&context, json!({"file_path": outside_arg}))
            .await,
    );
    assert!(read_outside.contains("escapes"), "{read_outside}");

    let write_outside = expect_error(
        write_tool
            .call(
                &context,
                json!({"file_path": outside_arg, "content": "nope"}),
            )
            .await,
    );
    assert!(write_outside.contains("escapes"), "{write_outside}");

    let edit_outside = expect_error(
        edit_tool
            .call(
                &context,
                json!({
                    "file_path": outside_arg,
                    "old_string": "outside",
                    "new_string": "pwned"
                }),
            )
            .await,
    );
    assert!(edit_outside.contains("escapes"), "{edit_outside}");
    assert_eq!(
        fs::read_to_string(&outside_file).expect("read outside"),
        "outside"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn all_tools_reject_symlink_escapes() {
    let root = workspace();
    let outside = workspace();
    let outside_file = outside.path().join("secret.txt");
    fs::write(&outside_file, "outside").expect("write outside");
    symlink(&outside_file, &root.path().join("escape.txt"));
    let context = tool_context(&root);
    let outside_arg = absolute_arg(&outside_file);

    let read_tool = ReadFileTool;
    let read_error = expect_error(
        read_tool
            .call(&context, json!({"file_path": "escape.txt"}))
            .await,
    );
    assert!(read_error.contains("escapes"), "{read_error}");

    let edit_tool = EditFileTool;
    let edit_error = expect_error(
        edit_tool
            .call(
                &context,
                json!({
                    "file_path": "escape.txt",
                    "old_string": "outside",
                    "new_string": "pwned"
                }),
            )
            .await,
    );
    assert!(edit_error.contains("escapes"), "{edit_error}");

    let write_tool = WriteFileTool;
    let write_error = expect_error(
        write_tool
            .call(
                &context,
                json!({"file_path": "escape.txt", "content": "pwned"}),
            )
            .await,
    );
    assert!(write_error.contains("escapes"), "{write_error}");

    assert_eq!(
        fs::read_to_string(&outside_file).expect("read outside"),
        "outside"
    );
    let absolute_read = expect_error(
        read_tool
            .call(&context, json!({"file_path": outside_arg}))
            .await,
    );
    assert!(absolute_read.contains("escapes"), "{absolute_read}");
}

#[cfg(unix)]
#[tokio::test]
async fn read_allows_symlink_pointing_inside_workspace() {
    let root = workspace();
    fs::write(root.path().join("real.txt"), "inside\n").expect("write real");
    symlink(Path::new("real.txt"), &root.path().join("alias.txt"));
    let context = tool_context(&root);
    let tool = ReadFileTool;

    let output = expect_success(tool.call(&context, json!({"file_path": "alias.txt"})).await);
    assert_eq!(
        output,
        read_envelope(
            &canonical_path(&root.path().join("real.txt")),
            "1: inside\n\n(End of file - total 1 lines)"
        )
    );
}

#[cfg(unix)]
#[tokio::test]
async fn edit_preserves_existing_file_permissions() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = workspace();
    let file = root.path().join("script.sh");
    fs::write(&file, "echo old\n").expect("write script");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).expect("set mode");
    let context = tool_context(&root);
    let tool = EditFileTool;

    expect_success(
        tool.call(
            &context,
            json!({
                "file_path": "script.sh",
                "old_string": "old",
                "new_string": "new"
            }),
        )
        .await,
    );
    assert_eq!(
        fs::read_to_string(&file).expect("read script"),
        "echo new\n"
    );
    let mode = fs::metadata(&file)
        .expect("script metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o640);
}

#[tokio::test]
async fn stateless_tools_resolve_against_each_call_context_root() {
    let first = workspace();
    let second = workspace();
    fs::write(first.path().join("note.txt"), "first\n").expect("write first note");
    fs::write(second.path().join("note.txt"), "second\n").expect("write second note");
    let first_context = tool_context(&first);
    let second_context = tool_context(&second);

    let read = ReadFileTool;
    let first_read = expect_success(
        read.call(&first_context, json!({"file_path": "note.txt"}))
            .await,
    );
    let second_read = expect_success(
        read.call(&second_context, json!({"file_path": "note.txt"}))
            .await,
    );
    assert!(
        first_read.contains("1: first"),
        "first context must read its own root: {first_read}"
    );
    assert!(
        second_read.contains("1: second"),
        "second context must read its own root: {second_read}"
    );

    let write = WriteFileTool;
    expect_success(
        write
            .call(
                &second_context,
                json!({"file_path": "created.txt", "content": "created in second"}),
            )
            .await,
    );
    assert!(!first.path().join("created.txt").exists());
    assert_eq!(
        fs::read_to_string(second.path().join("created.txt")).expect("read created file"),
        "created in second"
    );

    let edit = EditFileTool;
    expect_success(
        edit.call(
            &second_context,
            json!({"file_path": "note.txt", "old_string": "second", "new_string": "edited"}),
        )
        .await,
    );
    assert_eq!(
        fs::read_to_string(second.path().join("note.txt")).expect("read edited note"),
        "edited\n"
    );
    assert_eq!(
        fs::read_to_string(first.path().join("note.txt")).expect("read untouched note"),
        "first\n"
    );
}

#[tokio::test]
async fn deny_all_tool_context_blocks_all_file_access() {
    let dir = workspace();
    let file = dir.path().join("secret.txt");
    fs::write(&file, "secret\n").expect("write file");
    let context = ToolContext::deny_all();

    let read_err = expect_error(
        ReadFileTool
            .call(&context, json!({"file_path": file.to_string_lossy()}))
            .await,
    );
    assert!(read_err.contains("file access is disabled"), "{read_err}");

    let write_err = expect_error(
        WriteFileTool
            .call(
                &context,
                json!({"file_path": file.to_string_lossy(), "content": "nope"}),
            )
            .await,
    );
    assert!(write_err.contains("file access is disabled"), "{write_err}");
}

#[tokio::test]
async fn multi_root_tool_context_allows_union_and_blocks_outside() {
    let primary = workspace();
    let global_extra = workspace();
    let forbidden = workspace();
    fs::write(primary.path().join("local.txt"), "primary\n").expect("write local");
    fs::write(global_extra.path().join("shared.txt"), "shared\n").expect("write shared");
    fs::write(forbidden.path().join("private.txt"), "private\n").expect("write private");

    let context = ToolContext::with_allowed_roots(
        primary.path(),
        vec![
            primary.path().to_path_buf(),
            global_extra.path().to_path_buf(),
        ],
    );

    let local_out = expect_success(
        ReadFileTool
            .call(&context, json!({"file_path": "local.txt"}))
            .await,
    );
    assert!(local_out.contains("1: primary"), "{local_out}");

    let shared_path = global_extra.path().join("shared.txt");
    let shared_out = expect_success(
        ReadFileTool
            .call(
                &context,
                json!({"file_path": shared_path.to_string_lossy()}),
            )
            .await,
    );
    assert!(shared_out.contains("1: shared"), "{shared_out}");

    let forbidden_path = forbidden.path().join("private.txt");
    let forbidden_err = expect_error(
        ReadFileTool
            .call(
                &context,
                json!({"file_path": forbidden_path.to_string_lossy()}),
            )
            .await,
    );
    assert!(forbidden_err.contains("escapes"), "{forbidden_err}");

    let nonexistent_outside = forbidden.path().join("definitely-missing-file.txt");
    let nonexistent_err = expect_error(
        ReadFileTool
            .call(
                &context,
                json!({"file_path": nonexistent_outside.to_string_lossy()}),
            )
            .await,
    );
    assert!(
        nonexistent_err.contains("escapes"),
        "outside nonexistent path must report escape instead of existence oracle: {nonexistent_err}"
    );
}
