use rd_core::{ProjectId, RelPath, Result, Revision, RootId, RunId, Source, Stream};
use rd_lab::*;
use std::fs;

fn metric() -> MetricSpec {
    MetricSpec::new("recall", "ratio", Direction::Higher)
}

#[test]
fn csv_filters_keep_the_exact_row_and_digest() -> Result<()> {
    let data = b"dataset,scheme,mode,k,ef,recall,qps\r\nwiki,a,full,4,16,0.5,125\r\nwiki,a,full,4,32,0.75,80\r\nwiki,a,full,4,64,,10\r\n";
    let id = RunId::new();
    let file = RelPath::new("results/summary.csv")?;
    let input = RunOutput {
        id,
        stream: Stream::Artifact(file.clone()),
        bytes: data,
        truncated: false,
    };
    let mut spec = metric();
    spec.input = MetricInput::ProjectCsv(file);
    spec.filters.insert("ef".into(), "32".into());
    spec.filters.insert("dataset".into(), "wiki".into());
    let rows = extract_metrics(&input, &spec)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].value, Some(0.75));
    assert_eq!(rows[0].unit, "ratio");
    assert!(
        matches!(&rows[0].source, Source::Run { id: r, stream: Stream::Artifact(_), sha, lines } if *r == id && *sha == Revision::of(data) && lines.start == 3 && lines.end == 3)
    );
    spec.filters.insert("ef".into(), "64".into());
    assert_eq!(extract_metrics(&input, &spec)?[0].value, None);
    spec.filters.insert("ef".into(), "99".into());
    assert!(extract_metrics(&input, &spec)?.is_empty());
    Ok(())
}

#[test]
fn zero_is_real_but_missing_invalid_and_truncated_are_not() -> Result<()> {
    let mut spec = metric();
    spec.step = Some("step".into());
    let mut input = RunOutput { id: RunId::new(), stream: Stream::Stdout, bytes: b"log\n{\"step\":1,\"recall\":0}\n{\"step\":2,\"recall\":null}\n{\"step\":3,\"recall\":\"NaN\"}\n{\"step\":4}\n", truncated: false };
    let rows = extract_metrics(&input, &spec)?;
    assert_eq!(
        rows.iter().map(|r| r.value).collect::<Vec<_>>(),
        [Some(0.0), None, None, None]
    );
    assert_eq!(rows[0].step, Some(1));
    input.truncated = true;
    assert!(extract_metrics(&input, &spec)?
        .iter()
        .all(|r| r.value.is_none()));
    Ok(())
}

#[test]
fn only_declared_variable_can_change_and_seeds_are_paired() -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-metric-").tempdir()?;
    let root = tmp.path().join("code");
    fs::create_dir(&root)?;
    let truth = tmp.path().join("truth.txt");
    fs::write(&truth, "1 2 3 4")?;
    fs::write(root.join("evaluate.rs"), "fn main() {}")?;
    fs::write(root.join("Cargo.lock"), "locked")?;
    fs::write(root.join("candidates.txt"), "1 2 3 9")?;
    let mut spec = RunSpec::new(std::env::current_exe()?, metric());
    spec.name = "top4".into();
    spec.data_scope = "truth".into();
    spec.constraints = "k=4,threads=1".into();
    spec.inputs.push(truth.clone());
    spec.evaluator = Some(RelPath::new("evaluate.rs")?);
    spec.variable = Some(RelPath::new("candidates.txt")?);
    let base = Experiment::baseline(ProjectId::new(), RootId::new(), &root, "baseline", spec)?;
    let mut a = Run::prepare(base)?;
    a.status = RunStatus::Succeeded;
    a.exit_code = Some(0);
    a.stdout = Some(Revision::of(b"{\"recall\":0.75}\n"));
    a.observations = extract_metrics(
        &RunOutput {
            id: a.id,
            stream: Stream::Stdout,
            bytes: b"{\"recall\":0.75}\n",
            truncated: false,
        },
        &a.experiment.protocol.metric,
    )?;
    fs::write(root.join("candidates.txt"), "1 2 3 4")?;
    assert!(a.replay().is_err());
    let mut b = Run::prepare(
        a.experiment
            .branch("fixed selection", a.experiment.protocol.clone())?,
    )?;
    b.status = RunStatus::Succeeded;
    b.exit_code = Some(0);
    b.stdout = Some(Revision::of(b"{\"recall\":1.0}\n"));
    b.observations = extract_metrics(
        &RunOutput {
            id: b.id,
            stream: Stream::Stdout,
            bytes: b"{\"recall\":1.0}\n",
            truncated: false,
        },
        &b.experiment.protocol.metric,
    )?;
    let pair = compare(&[&a], &[&b])?;
    assert_eq!(pair.delta, 0.25);
    assert!(pair.baseline.sample_stddev.is_none());
    let mut a2 = a.clone();
    let mut b2 = b.clone();
    a2.experiment.protocol.seed = 2;
    b2.experiment.protocol.seed = 2;
    assert!(compare(&[&a], &[&b2]).is_err());
    assert!(compare(&[&a, &a], &[&b, &b]).is_err());
    assert_eq!(
        compare(&[&a, &a2], &[&b, &b2])?.candidate.sample_stddev,
        Some(0.0)
    );
    for change in 0..12 {
        let mut altered = b.clone();
        let exp = &mut altered.experiment;
        match change {
            0 => altered.status = RunStatus::Failed,
            1 => exp.protocol.constraints = "k=4,threads=2".into(),
            2 => exp.protocol.metric.unit = "%".into(),
            3 => exp.protocol.metric.direction = Direction::Lower,
            4 => exp.source_manifest.inputs[0].files[0].sha = Revision::of(b"other"),
            5 => exp.source_manifest.inputs.clear(),
            6 => {
                exp.source_manifest
                    .files
                    .iter_mut()
                    .find(|f| f.path.to_string() == "evaluate.rs")
                    .unwrap()
                    .sha = Revision::of(b"changed")
            }
            7 => {
                exp.source_manifest
                    .files
                    .iter_mut()
                    .find(|f| f.path.to_string() == "Cargo.lock")
                    .unwrap()
                    .sha = Revision::of(b"changed")
            }
            8 => altered.drift.push("运行期间源码变化".into()),
            9 => altered.observations[0].value = None,
            10 => exp.protocol.args.push("--different".into()),
            _ => altered.executable_sha = Some(Revision::of(b"different")),
        }
        assert!(compare(&[&a], &[&altered]).is_err(), "mismatch {change}");
    }
    fs::write(truth, "1 2 3 0")?;
    assert!(b.replay().is_err());
    Ok(())
}
