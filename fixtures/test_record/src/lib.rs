use uniffi;

#[derive(uniffi::Record, Clone)]
pub struct TestRecord {
    pub name: String,
    pub age: u32,
    pub email: Option<String>,
}

#[uniffi::export]
pub fn create_test_record(name: String, age: u32, email: Option<String>) -> TestRecord {
    TestRecord { name, age, email }
}

#[uniffi::export]
pub fn get_record_name(record: TestRecord) -> String {
    record.name
}

uniffi::include_scaffolding!("api");
