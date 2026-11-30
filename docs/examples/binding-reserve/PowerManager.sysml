package BatteryDemo {
    private import ScalarValues::*;
    private import StandardViewDefinitions::*;

    requirement def ChargeReserve {
        doc /* The station stays above its reserve for a minimum time. */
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

    part def Battery {
        attribute charge : Real;
    }

    part def Load {
        attribute actualPower : Real;
    }

    part station {
        part battery : Battery;
        part load : Load;
        state manager : PowerManager;
    }

    view stationParts : GeneralView { expose station::**; }
    view managerStates : StateTransitionView { expose station::manager; }
}
