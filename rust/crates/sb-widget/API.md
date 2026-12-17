# sb-widget
parse(&serde_json::Value) validates and normalizes Widget. All Go data structs are
public, serde uses the original tags. Widget::interactive identifies forms/buttons.
Image::read/load bound bytes and dimensions before retaining encoded image data.
event/replies/event_label/tool_result implement transcript markers and tool replies.
Limits are exposed as uppercase snake_case constants.
