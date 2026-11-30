model Battery
  parameter Real capacity(unit="J") = 20000;
  input Real loadPower(unit="W");
  output Real charge(start=0.285, fixed=true);
equation
  der(charge) = -loadPower / capacity;
end Battery;
