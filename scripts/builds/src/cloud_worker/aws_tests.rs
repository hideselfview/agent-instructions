use super::*;

#[test]
fn an_instance_ended_by_a_call_is_not_one_aws_took_back() {
    let instance = |id: &str, state: &str, reason: &str| {
        format!(
            r#"{{"InstanceId":"{id}","InstanceType":"c8g.24xlarge","LaunchTime":"2027-01-15T08:00:00+00:00","Placement":{{"AvailabilityZone":"us-east-1a"}},"State":{{"Name":"{state}"}},"StateReason":{{"Code":"{reason}"}},"Tags":[{{"Key":"builds-box","Value":"2"}}]}}"#
        )
    };
    let json = format!(
        r#"{{"Reservations":[{{"Instances":[{},{},{}]}}]}}"#,
        instance("i-1", "pending", "-"),
        instance("i-2", "terminated", "Client.UserInitiatedShutdown"),
        instance("i-3", "shutting-down", "Server.SpotInstanceTermination"),
    );
    let lives: Vec<Life> = parse_instances(&json)
        .unwrap()
        .into_iter()
        .map(|instance| instance.life)
        .collect();
    assert_eq!(lives, [Life::Pending, Life::Ended, Life::Reclaimed]);
}

#[test]
fn a_volume_is_available_while_no_instance_holds_it() {
    let json = r#"{"Volumes":[
        {"VolumeId":"vol-b","AvailabilityZone":"us-east-1b","State":"in-use","Tags":[{"Key":"builds-box","Value":"2"}]},
        {"VolumeId":"vol-a","AvailabilityZone":"us-east-1a","State":"available","Tags":[{"Key":"builds-box","Value":"1"}]}
    ]}"#;
    let volumes = parse_volumes(json).unwrap();
    assert_eq!(volumes[0].id, "vol-a");
    assert!(volumes[0].available);
    assert!(!volumes[1].available);
}

#[test]
fn a_launch_with_no_capacity_has_no_room() {
    assert!(has_no_room(
        "aws ec2 run-instances failed (exit status: 254): An error occurred (InsufficientInstanceCapacity) when calling the RunInstances operation"
    ));
    assert!(!has_no_room(
        "aws ec2 run-instances failed (exit status: 254): An error occurred (UnauthorizedOperation) when calling the RunInstances operation"
    ));
}

#[test]
fn the_newest_price_is_the_spot_price() {
    let json = r#"{"SpotPriceHistory":[
        {"SpotPrice":"0.90","Timestamp":"2027-01-15T07:00:00+00:00"},
        {"SpotPrice":"0.96","Timestamp":"2027-01-15T08:00:00+00:00"}
    ]}"#;
    assert_eq!(parse_price(json).unwrap().as_deref(), Some("0.96"));
}
