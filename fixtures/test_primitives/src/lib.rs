use uniffi::Record;

#[derive(Record)]
pub struct TestStruct {
    pub string_field: String,
    pub int_field: i32,
    pub bool_field: bool,
}

uniffi::include_scaffolding!();
