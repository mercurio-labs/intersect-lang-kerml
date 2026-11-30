package BatteryDemo {
    private import ScalarValues::*;
    item def BatteryLow;
    state def PowerManager {
        entry; then Normal;
        state Normal;
        state LowPower;
        attribute thresholdPercent : Integer := 20;
        attribute normalWatts : Integer := 40;
        attribute lowPowerWatts : Integer := 10;
        transition conserve first Normal accept BatteryLow then LowPower;
    }
}
