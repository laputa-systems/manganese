use diagnostics::{Collector, Context, Field, Kind, Level, RecordError, Value};

fn context(process: u32, thread: u64, time_ns: u64) -> Context {
    Context { process, thread, time_ns }
}

#[test]
fn capacity_drops_new_records_and_take_resets_storage() {
    let collector = Collector::new(1, 128);
    collector.event(context(1, 2, 3), "first", &[]).unwrap();
    assert_eq!(collector.event(context(1, 2, 4), "second", &[]), Err(RecordError::Full));
    let batch = collector.take();
    assert_eq!(batch.records.len(), 1);
    assert_eq!(batch.dropped, 1);
    assert_eq!(batch.records[0].name, "first");
    assert!(collector.take().records.is_empty());
    collector.event(context(1, 2, 5), "third", &[]).unwrap();
}

#[test]
fn bounded_payload_rejects_without_partial_record() {
    let collector = Collector::new(4, 8);
    assert_eq!(collector.event(context(1, 2, 3), "123456789", &[]), Err(RecordError::TooLarge));
    assert_eq!(collector.event(context(1, 2, 3), "a", &[Field::new("bc", Value::Text("123456"))]), Err(RecordError::TooLarge));
    let batch = collector.take();
    assert!(batch.records.is_empty());
    assert_eq!(batch.dropped, 2);
}

#[test]
fn producers_correlate_span_events_logs_and_metrics() {
    let collector = Collector::new(16, 128);
    let span = collector.begin_span(context(7, 11, 100), "request", &[]).unwrap();
    let id = span.id();
    let producer = collector.clone();
    std::thread::spawn(move || {
        producer.event_in_span(context(7, 12, 110), id, "received", &[Field::new("bytes", Value::Integer(8))]).unwrap();
        producer.log(context(7, 12, 120), Level::Warn, "slow", &[Field::new("url", Value::Text("/"))]).unwrap();
        producer.histogram(context(7, 12, 130), "latency", 42).unwrap();
    }).join().unwrap();
    span.end(context(7, 11, 140), &[]).unwrap();
    let batch = collector.take();
    assert_eq!(batch.dropped, 0);
    assert_eq!(batch.records.len(), 5);
    assert_eq!(batch.records[0].kind, Kind::SpanBegin { id });
    assert_eq!(batch.records[1].kind, Kind::Event { span: Some(id) });
    assert_eq!(batch.records[1].context, context(7, 12, 110));
    assert_eq!(batch.records[1].fields[0].value, diagnostics::OwnedValue::Integer(8));
    assert_eq!(batch.records[2].kind, Kind::Log { level: Level::Warn });
    assert_eq!(batch.records[3].kind, Kind::Histogram { sample: 42 });
    assert_eq!(batch.records[4].kind, Kind::SpanEnd { id });
    assert_eq!(id.process(), 7);
}
