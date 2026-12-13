fn exchange(request: Value) -> Value {
    use std::io::Write;
    println!("EVAL {request}");
    std::io::stdout().flush().unwrap();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}
