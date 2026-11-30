package BatteryDemo {
    private import ScalarValues::*;
    requirement def ChargeReserve {
        attribute reservePercent : Integer := 10;
        attribute minimumSeconds : Integer := 300;
    }
    item def BatteryLow;
    state def PowerManager {
        entry; then Normal;
        state Normal;
        state LowPower;
        attribute thresholdPercent : Integer := 20;
        attribute earlyThresholdPercent : Integer := 25;
        attribute normalWatts : Integer := 40;
        attribute lowPowerWatts : Integer := 10;
        transition conserve first Normal accept BatteryLow then LowPower;
    }
}
